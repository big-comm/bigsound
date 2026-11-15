//! The window: a sidebar of pages, each with its state as the subtitle,
//! beside the page chosen, and a status page in place of both until the
//! daemon answers. It opens at once; the daemon's state and PipeWire's graph
//! reach the pages as they come.
use crate::advanced::{Advanced, Equalizer};
use crate::audio::Audio;
use crate::cards::Cards;
use crate::client::{Client, Notice, Ui};
use crate::controls::Controls;
use crate::daemon::State;
use crate::devices::Devices;
use crate::presets::{self, Presets};
use crate::processing::Processing;
use crate::programs::Programs;
use crate::running::Running;
use crate::silence::ProgramName;
use crate::{about_dialog, n, naming, targets, tr, APP_ID};
use bigsound_audio::NodeKind;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// The sidebar's pages, in order: the content stack's name, the title and the
/// icon. The processing icon is the first of `targets::EQUALIZER_ICONS` the
/// theme has.
const PAGES: [(&str, &str, Option<&str>); 5] = [
    ("processing", n("Sound quality"), None),
    ("programs", n("Programs"), Some("view-app-grid-symbolic")),
    ("output", n("Output"), Some("audio-speakers-symbolic")),
    ("input", n("Input"), Some("audio-input-microphone-symbolic")),
    ("cards", n("Sound cards"), Some("audio-card-symbolic")),
];
const PROCESSING_PAGE: u32 = 0;
const PROGRAMS_PAGE: u32 = 1;
const OUTPUT_PAGE: u32 = 2;
const INPUT_PAGE: u32 = 3;
const CARDS_PAGE: u32 = 4;

/// A page of the content side: its header bar with the primary menu, and
/// `top` under the header.
fn content_view(content: &impl IsA<gtk::Widget>, top: Option<&adw::Banner>) -> adw::ToolbarView {
    let menu = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .popover(&presets::main_menu())
        .primary(true)
        .tooltip_text(tr("Main menu"))
        .build();
    // Else the button is named after the items of its popover.
    menu.update_property(&[gtk::accessible::Property::Label(&tr("Main menu"))]);
    let header = adw::HeaderBar::new();
    header.pack_end(&menu);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    if let Some(top) = top {
        view.add_top_bar(top);
    }
    view.set_content(Some(content));
    view
}

/// The back button a header bar shows in `widget`.
fn back_button(widget: &gtk::Widget) -> Option<gtk::Widget> {
    if widget
        .downcast_ref::<gtk::Button>()
        .and_then(|button| button.action_name())
        .is_some_and(|action| action == "navigation.pop")
    {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(each) = child {
        if let Some(found) = back_button(&each) {
            return Some(found);
        }
        child = each.next_sibling();
    }
    None
}

/// A profile's name and its values once fetched.
type Reference = (String, Option<HashMap<String, f64>>);

/// The parameters of a profile as `GetProfile` gives it.
fn profile_params(json: &str) -> Option<HashMap<String, f64>> {
    let profile: serde_json::Value = serde_json::from_str(json).ok()?;
    serde_json::from_value(profile.get("params")?.clone()).ok()
}

/// Every page of the window, and what they share.
struct Pages {
    presets: Rc<Presets>,
    controls: Rc<Controls>,
    processing: Rc<Processing>,
    advanced: Rc<Advanced>,
    equalizer: Rc<Equalizer>,
    audio: Rc<Audio>,
    outputs: Rc<Devices>,
    inputs: Rc<Devices>,
    programs: Rc<Programs>,
}

impl Pages {
    /// The pages, over the daemon connection `client`; `shown` is the state
    /// shown last, which the dialogs read.
    fn new(client: &Weak<Client>, updating: &Rc<Cell<bool>>, shown: &Rc<RefCell<State>>) -> Self {
        let presets = Presets::new(shown, client);
        let controls = Controls::new(client.clone(), updating.clone());
        let audio = Audio::new();
        let programs = Programs::new(&audio, client);
        // A program in a sentence of the other pages reads as its strip.
        let program_name: ProgramName = {
            let programs = Rc::downgrade(&programs);
            Rc::new(move |node| {
                programs
                    .upgrade()
                    .map(|programs| programs.name_of(node))
                    .unwrap_or_default()
            })
        };
        Pages {
            processing: Processing::new(
                &controls,
                &presets,
                (shown, &audio, &program_name),
                client,
                updating,
            ),
            advanced: Rc::new(Advanced::new(&controls, &presets, client, updating)),
            equalizer: Equalizer::new(&controls, client),
            outputs: Devices::new(NodeKind::Sink, (&audio, &program_name), client),
            inputs: Devices::new(NodeKind::Source, (&audio, &program_name), client),
            programs,
            presets,
            controls,
            audio,
        }
    }

    /// Qualidade do som and its subpages; entering a subpage puts the focus
    /// on the way back.
    fn navigation(&self) -> adw::NavigationView {
        let navigation = adw::NavigationView::new();
        for (tag, title, view) in [
            (
                "processing",
                tr("Sound quality"),
                content_view(&self.processing.page, Some(&self.processing.banner)),
            ),
            (
                "advanced",
                tr("Advanced settings"),
                content_view(&self.advanced.page, None),
            ),
            (
                "equalizer",
                tr("Equalizer"),
                content_view(&self.equalizer.page, None),
            ),
        ] {
            navigation.add(&adw::NavigationPage::with_tag(&view, &title, tag));
        }
        navigation.connect_pushed(|navigation| {
            if let Some(back) = navigation
                .visible_page()
                .and_then(|page| back_button(page.upcast_ref()))
            {
                back.grab_focus();
            }
        });
        navigation
    }

    /// Placas de som, whose link to a screen's formats opens the card's
    /// output in Saída.
    fn cards(&self, sidebar: &adw::Sidebar) -> Rc<Cards> {
        let (sidebar, outputs, audio) = (
            sidebar.downgrade(),
            Rc::downgrade(&self.outputs),
            Rc::downgrade(&self.audio),
        );
        Cards::new(&self.audio, move |card| {
            let (Some(sidebar), Some(outputs), Some(audio)) =
                (sidebar.upgrade(), outputs.upgrade(), audio.upgrade())
            else {
                return;
            };
            sidebar.set_selected(OUTPUT_PAGE);
            let graph = audio.graph();
            if let Some(graph) = graph.as_ref() {
                outputs.open(card, graph);
            }
        })
    }

    /// The content side: a page per sidebar item, by name.
    fn content(&self, navigation: &adw::NavigationView, cards: &Cards) -> gtk::Stack {
        let content = gtk::Stack::new();
        let stack_name = |page: u32| Some(PAGES[page as usize].0);
        content.add_named(navigation, stack_name(PROCESSING_PAGE));
        content.add_named(
            &content_view(&self.programs.page, Some(&self.programs.banner)),
            stack_name(PROGRAMS_PAGE),
        );
        content.add_named(
            &content_view(&self.outputs.page, None),
            stack_name(OUTPUT_PAGE),
        );
        content.add_named(
            &content_view(&self.inputs.page, None),
            stack_name(INPUT_PAGE),
        );
        content.add_named(&content_view(&cards.page, None), stack_name(CARDS_PAGE));
        content
    }

    /// The levels of the strips on the page in view, and of nothing while
    /// the window is hidden or minimized: a meter taps the device it reads.
    fn meters(&self, window: &adw::ApplicationWindow, sidebar: &adw::Sidebar) -> Rc<dyn Fn()> {
        let (window, sidebar, audio) = (
            window.downgrade(),
            sidebar.downgrade(),
            Rc::downgrade(&self.audio),
        );
        let (outputs, inputs, programs) = (
            self.outputs.clone(),
            self.inputs.clone(),
            self.programs.clone(),
        );
        Rc::new(move || {
            let (Some(window), Some(sidebar), Some(audio)) =
                (window.upgrade(), sidebar.upgrade(), audio.upgrade())
            else {
                return;
            };
            let seen = window.is_visible() && !minimized(&window);
            let page = sidebar.selected();
            let shown = match page {
                OUTPUT_PAGE => Some(&outputs),
                INPUT_PAGE => Some(&inputs),
                _ => None,
            }
            .filter(|_| seen);
            let on_programs = seen && page == PROGRAMS_PAGE;
            let nodes = match (shown, audio.graph().as_ref()) {
                (Some(page), Some(graph)) => page.metered(graph),
                (None, Some(graph)) if on_programs => programs.metered(graph),
                _ => Vec::new(),
            };
            for page in [&outputs, &inputs] {
                let metered = shown.is_some_and(|shown| Rc::ptr_eq(shown, page));
                page.silence_except(if metered { &nodes } else { &[] });
            }
            programs.silence_except(if on_programs { &nodes } else { &[] });
            programs.follow_players(on_programs);
            audio.watch(nodes);
        })
    }

    /// The sound arriving at a node reaches the page in view.
    fn follow_levels(&self, sidebar: &adw::Sidebar) {
        let (outputs, inputs, programs, sidebar) = (
            self.outputs.clone(),
            self.inputs.clone(),
            self.programs.clone(),
            sidebar.downgrade(),
        );
        self.audio.connect_level(
            move |node, peak| match sidebar.upgrade().map(|s| s.selected()) {
                Some(OUTPUT_PAGE) => outputs.level(node, peak),
                Some(INPUT_PAGE) => inputs.level(node, peak),
                Some(PROGRAMS_PAGE) => programs.level(node, peak),
                _ => {}
            },
        );
    }

    /// Each reading of the graph reaches the mixer pages and the sidebar's
    /// subtitles, then the meters.
    fn follow_graph(
        &self,
        cards: &Rc<Cards>,
        items: &[adw::SidebarItem; 5],
        shown: &Rc<RefCell<State>>,
        meters: &Rc<dyn Fn()>,
    ) {
        let (outputs, inputs, programs, cards, processing, advanced, shown, meters) = (
            self.outputs.clone(),
            self.inputs.clone(),
            self.programs.clone(),
            cards.clone(),
            self.processing.clone(),
            self.advanced.clone(),
            shown.clone(),
            meters.clone(),
        );
        let [processing_item, programs_item, output_item, input_item, cards_item] = items.clone();
        self.audio.connect_graph(move |graph| {
            outputs.show(graph);
            inputs.show(graph);
            programs.show(graph);
            cards.show(graph);
            let unavailable = tr("No sound server");
            match graph {
                Some(graph) => {
                    programs_item.set_subtitle(Some(&Programs::summary(graph)));
                    output_item.set_subtitle(Some(&outputs.summary(graph)));
                    input_item.set_subtitle(Some(&inputs.summary(graph)));
                    cards_item.set_subtitle(Some(&Cards::summary(graph)));
                    processing.set_device_line(naming::described(graph, &shown.borrow().device));
                }
                None => {
                    for item in [&programs_item, &output_item, &input_item, &cards_item] {
                        item.set_subtitle(Some(&unavailable));
                    }
                    processing.set_device_line(None);
                }
            }
            processing.show_graph(graph);
            processing_item.set_subtitle(Some(&processing_subtitle(
                &shown.borrow(),
                processing.all_clear(),
            )));
            advanced.show_device(&processing.device_name(&shown.borrow()));
            meters();
        });
    }

    /// Below 840 px the tools of the strips keep their icons and lose their
    /// words, and the names take the room.
    fn narrow_breakpoint(&self, window: &adw::ApplicationWindow) {
        let breakpoint = adw::Breakpoint::new(
            adw::BreakpointCondition::parse("max-width: 839px")
                .expect("a literal condition parses"),
        );
        let words = |shown: bool| {
            let pages = [Rc::downgrade(&self.outputs), Rc::downgrade(&self.inputs)];
            let programs = Rc::downgrade(&self.programs);
            move |_: &adw::Breakpoint| {
                for page in pages.iter().filter_map(Weak::upgrade) {
                    page.set_words(shown);
                }
                if let Some(programs) = programs.upgrade() {
                    programs.set_words(shown);
                }
            }
        };
        breakpoint.connect_apply(words(false));
        breakpoint.connect_unapply(words(true));
        big_gtk_kit::breakpoint::add(window, breakpoint);
    }
}

/// Wayland tells a window it is minimized or out of sight as suspended;
/// MINIMIZED is what other backends say.
fn minimized(window: &adw::ApplicationWindow) -> bool {
    window
        .surface()
        .and_downcast::<gtk::gdk::Toplevel>()
        .is_some_and(|toplevel| {
            toplevel
                .state()
                .intersects(gtk::gdk::ToplevelState::MINIMIZED | gtk::gdk::ToplevelState::SUSPENDED)
        })
}

/// The window itself; a close waits for the writes the daemon accepted.
fn new_window(app: &adw::Application, client: &Weak<Client>) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("BigSound")
        .icon_name(APP_ID)
        .default_width(1000)
        .default_height(720)
        .width_request(770)
        .height_request(400)
        .build();
    let client = client.clone();
    window.connect_close_request(move |window| match client.upgrade() {
        Some(client) if client.writes_pending() => {
            client.ui().closing.set(true);
            window.set_cursor_from_name(Some("wait"));
            glib::Propagation::Stop
        }
        _ => glib::Propagation::Proceed,
    });
    window
}

/// The sidebar's items, in the order of [`PAGES`], and the icon of
/// Qualidade do som, the first equalizer icon the theme has. A
/// sidebar item takes an icon by name only. A fault shows in place of the
/// icon: a suffix would take the room of the title.
fn sidebar_items(
    sidebar: &adw::Sidebar,
    window: &adw::ApplicationWindow,
) -> ([adw::SidebarItem; 5], &'static str) {
    let section = adw::SidebarSection::new();
    let theme = gtk::IconTheme::for_display(&WidgetExt::display(window));
    let equalizer_icon = targets::EQUALIZER_ICONS
        .into_iter()
        .find(|name| theme.has_icon(name))
        .unwrap_or(targets::EQUALIZER_ICONS[1]);
    let items = PAGES.map(|(_, title, icon)| {
        let item = adw::SidebarItem::builder()
            .title(tr(title))
            .icon_name(icon.unwrap_or(equalizer_icon))
            .build();
        section.append(item.clone());
        item
    });
    sidebar.append(section);
    name_sidebar_rows(sidebar, &items);
    (items, equalizer_icon)
}

/// The rows of `widget` and its descendants, in the order they are drawn.
fn list_rows(widget: &gtk::Widget, rows: &mut Vec<gtk::ListBoxRow>) {
    let mut child = widget.first_child();
    while let Some(each) = child {
        match each.downcast_ref::<gtk::ListBoxRow>() {
            Some(row) => rows.push(row.clone()),
            None => list_rows(&each, rows),
        }
        child = each.next_sibling();
    }
}

/// AdwSidebar (libadwaita 1.10) leaves its rows without an accessible name,
/// so Tab into the sidebar reaches a list item a screen reader reads as
/// nothing. Each row takes its item's title as its name and its subtitle,
/// the page's state, as its description, and follows the subtitle.
fn name_sidebar_rows(sidebar: &adw::Sidebar, items: &[adw::SidebarItem; 5]) {
    let mut rows = Vec::new();
    list_rows(sidebar.upcast_ref(), &mut rows);
    for (row, item) in rows.iter().zip(items) {
        row.update_property(&[gtk::accessible::Property::Label(
            &item.title().unwrap_or_default(),
        )]);
        // Weak: the row holds its item.
        let row = row.downgrade();
        item.connect_subtitle_notify(move |item| {
            if let Some(row) = row.upgrade() {
                row.update_property(&[gtk::accessible::Property::Description(
                    &item.subtitle().unwrap_or_default(),
                )]);
            }
        });
    }
}

/// Choosing a sidebar item shows its page, and the meters follow the page
/// in view and the window coming into sight or going out of it.
fn follow_view(
    window: &adw::ApplicationWindow,
    sidebar: &adw::Sidebar,
    content: &gtk::Stack,
    content_page: &adw::NavigationPage,
    meters: &Rc<dyn Fn()>,
) {
    let (content, page, selected) = (
        content.downgrade(),
        content_page.downgrade(),
        meters.clone(),
    );
    sidebar.connect_selected_notify(move |sidebar| {
        let (Some(content), Some(page)) = (content.upgrade(), page.upgrade()) else {
            return;
        };
        let (name, title, _) = PAGES[(sidebar.selected() as usize).min(PAGES.len() - 1)];
        content.set_visible_child_name(name);
        page.set_title(&tr(title));
        selected();
    });
    let visible = meters.clone();
    window.connect_visible_notify(move |_| visible());
    let meters = meters.clone();
    window.connect_realize(move |window| {
        if let Some(surface) = window.surface() {
            let meters = meters.clone();
            surface.connect_notify_local(Some("state"), move |_, _| meters());
        }
    });
}

/// The views the shortcuts and the tests open.
fn view_actions(
    app: &adw::Application,
    sidebar: &adw::Sidebar,
    navigation: &adw::NavigationView,
) -> Vec<gio::SimpleAction> {
    let mut actions = Vec::new();
    for (name, page, tags, accelerator) in [
        (
            "processing-view",
            PROCESSING_PAGE,
            &["processing"][..],
            Some("<Primary>1"),
        ),
        (
            "advanced-view",
            PROCESSING_PAGE,
            &["processing", "advanced"][..],
            None,
        ),
        (
            "equalizer-view",
            PROCESSING_PAGE,
            &["processing", "advanced", "equalizer"][..],
            None,
        ),
        ("programs-view", PROGRAMS_PAGE, &[][..], Some("<Primary>2")),
        ("output-view", OUTPUT_PAGE, &[][..], Some("<Primary>3")),
        ("input-view", INPUT_PAGE, &[][..], Some("<Primary>4")),
        ("cards-view", CARDS_PAGE, &[][..], Some("<Primary>5")),
    ] {
        let action = gio::SimpleAction::new(name, None);
        let (sidebar, navigation) = (sidebar.downgrade(), navigation.downgrade());
        action.connect_activate(move |_, _| {
            let (Some(sidebar), Some(navigation)) = (sidebar.upgrade(), navigation.upgrade())
            else {
                return;
            };
            sidebar.set_selected(page);
            if !tags.is_empty() {
                navigation.replace_with_tags(tags);
            }
        });
        app.add_action(&action);
        if let Some(accelerator) = accelerator {
            app.set_accels_for_action(&format!("app.{name}"), &[accelerator]);
        }
        actions.push(action);
    }
    actions
}

/// "Proteção contra estouro" under a volume past 100 %: Ajustes avançados,
/// scrolled to the protection, with the focus on its switch.
fn protection_action(
    app: &adw::Application,
    sidebar: &adw::Sidebar,
    navigation: &adw::NavigationView,
    advanced: &Advanced,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new("protection-view", None);
    let (sidebar, navigation) = (sidebar.downgrade(), navigation.downgrade());
    let limiter = advanced.limiter.downgrade();
    action.connect_activate(move |_, _| {
        let (Some(sidebar), Some(navigation), Some(limiter)) =
            (sidebar.upgrade(), navigation.upgrade(), limiter.upgrade())
        else {
            return;
        };
        sidebar.set_selected(PROCESSING_PAGE);
        navigation.replace_with_tags(&["processing", "advanced"]);
        // Once the page is laid out, so the focus scrolls it into view.
        let limiter = limiter.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(limiter) = limiter.upgrade() {
                limiter.grab_focus();
            }
        });
    });
    app.add_action(&action);
    action
}

/// Saída with the focus where an action that opens it leads: the
/// parameter is one of the `silence::FOCUS_*` places.
fn output_focus_action(
    app: &adw::Application,
    sidebar: &adw::Sidebar,
    outputs: &Rc<Devices>,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new("output-focus", Some(glib::VariantTy::STRING));
    let (sidebar, outputs) = (sidebar.downgrade(), Rc::downgrade(outputs));
    action.connect_activate(move |_, focus| {
        let (Some(sidebar), Some(focus)) = (
            sidebar.upgrade(),
            focus.and_then(glib::Variant::str).map(str::to_owned),
        ) else {
            return;
        };
        sidebar.set_selected(OUTPUT_PAGE);
        // Once the page is laid out, so the focus scrolls it into view.
        let outputs = outputs.clone();
        glib::idle_add_local_once(move || {
            if let Some(outputs) = outputs.upgrade() {
                outputs.focus(&focus);
            }
        });
    });
    app.add_action(&action);
    action
}

/// The primary menu's actions; a dialog gives the focus back to where it
/// was when the menu closed. The About dialog is built once per window; the
/// report fixes what it finds through `client`, with the state `shown`.
fn menu_actions(
    window: &adw::ApplicationWindow,
    presets: &Rc<Presets>,
    (client, shown): (&Weak<Client>, &Rc<RefCell<State>>),
) -> Vec<gio::SimpleAction> {
    let opener = |window: &adw::ApplicationWindow| {
        GtkWindowExt::focus(window).unwrap_or_else(|| window.clone().upcast())
    };
    let mut actions = Vec::new();
    for name in ["save-preset", "import-preset", "export-preset"] {
        let action = gio::SimpleAction::new(name, None);
        let (window_ref, presets) = (window.downgrade(), Rc::downgrade(presets));
        action.connect_activate(move |_, _| {
            let (Some(window), Some(presets)) = (window_ref.upgrade(), presets.upgrade()) else {
                return;
            };
            let opener = opener(&window);
            match name {
                "save-preset" => presets.save(&opener),
                "import-preset" => presets.import(&opener),
                _ => presets.export_menu(&opener),
            }
        });
        window.add_action(&action);
        actions.push(action);
    }
    let about = gio::SimpleAction::new("about", None);
    let (window_ref, dialog) = (window.downgrade(), OnceCell::new());
    about.connect_activate(move |_, _| {
        if let Some(window) = window_ref.upgrade() {
            dialog.get_or_init(about_dialog).present(Some(&window));
        }
    });
    window.add_action(&about);
    // Open while the daemon is away too, when a diagnosis matters most.
    let report = gio::SimpleAction::new("diagnostic-report", None);
    let (window_ref, client, shown) = (window.downgrade(), client.clone(), shown.clone());
    report.connect_activate(move |_, _| {
        if let Some(window) = window_ref.upgrade() {
            crate::report::open_report(&window, &client, &shown);
        }
    });
    window.add_action(&report);
    actions
}

/// A preset just imported: Escolher, with its tile focused.
fn show_preset_action(
    window: &adw::ApplicationWindow,
    sidebar: &adw::Sidebar,
    navigation: &adw::NavigationView,
    processing: &Rc<Processing>,
) {
    let action = gio::SimpleAction::new("show-preset", Some(glib::VariantTy::STRING));
    let (sidebar, navigation) = (sidebar.downgrade(), navigation.downgrade());
    let processing = Rc::downgrade(processing);
    action.connect_activate(move |_, name| {
        let (Some(sidebar), Some(navigation), Some(processing), Some(name)) = (
            sidebar.upgrade(),
            navigation.upgrade(),
            processing.upgrade(),
            name.and_then(glib::Variant::str),
        ) else {
            return;
        };
        sidebar.set_selected(PROCESSING_PAGE);
        navigation.replace_with_tags(&["processing"]);
        processing.reveal_preset(name);
    });
    window.add_action(&action);
}

/// The status page shown until the daemon answers: its view, the page, the
/// spinner, the reason to copy and Start.
fn status_page() -> (
    adw::ToolbarView,
    adw::StatusPage,
    gtk::Spinner,
    gtk::Label,
    gtk::Button,
) {
    let status = adw::StatusPage::new();
    status.set_vexpand(true);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 18);
    column.set_halign(gtk::Align::Center);
    let spinner = gtk::Spinner::new();
    spinner.set_size_request(32, 32);
    column.append(&spinner);
    // Selectable, so the error can be copied into a report.
    let detail = gtk::Label::builder()
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .build();
    column.append(&detail);
    let start = gtk::Button::builder()
        .label(tr("Start"))
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();
    column.append(&start);
    status.set_child(Some(&column));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&status));
    (view, status, spinner, detail, start)
}

/// The sidebar beside the content.
fn split_view(
    sidebar: &adw::Sidebar,
    content_page: &adw::NavigationPage,
) -> adw::NavigationSplitView {
    let sidebar_view = adw::ToolbarView::new();
    sidebar_view.add_top_bar(&adw::HeaderBar::new());
    sidebar_view.set_content(Some(sidebar));
    let sidebar_page = adw::NavigationPage::new(&sidebar_view, "BigSound");
    adw::NavigationSplitView::builder()
        .sidebar(&sidebar_page)
        .content(content_page)
        .min_sidebar_width(264.0)
        .max_sidebar_width(264.0)
        .build()
}

/// The sidebar's Qualidade do som subtitle for `state`, the word of its
/// status card: what it is optimized for while on, chosen or automatic
/// ("Ligado · Caixas de som"); "all good" only once the graph is
/// `all_clear`.
fn processing_subtitle(state: &State, all_clear: bool) -> String {
    match Running::of(state) {
        Running::Live => tr("On · {target}").replace("{target}", &targets::title(&state.profile)),
        running => running.word(all_clear),
    }
}

/// What a state from the daemon reaches: the pages, the sidebar's item of
/// Qualidade do som, and the values of the profile in use, which the
/// sliders mark and Restaurar returns to, fetched once per profile.
struct Followers {
    updating: Rc<Cell<bool>>,
    client: Weak<Client>,
    audio: Weak<Audio>,
    controls: Rc<Controls>,
    processing: Rc<Processing>,
    outputs: Rc<Devices>,
    inputs: Rc<Devices>,
    advanced: Rc<Advanced>,
    equalizer: Rc<Equalizer>,
    programs: Rc<Programs>,
    processing_item: adw::SidebarItem,
    equalizer_icon: &'static str,
    shown: Rc<RefCell<State>>,
    reference: Rc<RefCell<Reference>>,
}

impl Followers {
    /// What the state reaches: the `pages`, the sidebar's `item` of
    /// Qualidade do som with its icon, and `shown`, the state the
    /// dialogs read.
    fn new(
        pages: Pages,
        (processing_item, equalizer_icon): (adw::SidebarItem, &'static str),
        shown: Rc<RefCell<State>>,
        updating: Rc<Cell<bool>>,
        client: Weak<Client>,
    ) -> Self {
        Followers {
            updating,
            client,
            audio: Rc::downgrade(&pages.audio),
            controls: pages.controls,
            processing: pages.processing,
            outputs: pages.outputs,
            inputs: pages.inputs,
            advanced: pages.advanced,
            equalizer: pages.equalizer,
            programs: pages.programs,
            processing_item,
            equalizer_icon,
            shown,
            reference: Rc::default(),
        }
    }

    /// Show `state` everywhere, with the shared `updating` flag set.
    fn sync(&self, state: &State) {
        self.updating.set(true);
        self.controls.sync(state);
        let device_line = self.audio.upgrade().and_then(|audio| {
            let graph = audio.graph();
            graph
                .as_ref()
                .and_then(|graph| naming::described(graph, &state.device))
        });
        self.processing.sync(state, device_line);
        self.advanced
            .show_device(&self.processing.device_name(state));
        self.outputs.sync(state);
        self.inputs.sync(state);
        {
            let reference = self.reference.borrow();
            self.advanced.sync(
                state,
                reference
                    .1
                    .as_ref()
                    .filter(|_| reference.0 == state.profile),
            );
        }
        self.equalizer.sync(state);
        self.programs.sync(state);
        self.show_processing_item(state);
        *self.shown.borrow_mut() = state.clone();
        self.updating.set(false);
        self.fetch_reference(state);
    }

    /// The sidebar's Qualidade do som: what processing does, and an
    /// error icon while something keeps it from running or a module failed.
    fn show_processing_item(&self, state: &State) {
        let running = Running::of(state);
        let fault = running.blocked() || state.enabled && !state.failed_modules.is_empty();
        self.processing_item.set_icon_name(Some(if fault {
            "dialog-error-symbolic"
        } else {
            self.equalizer_icon
        }));
        self.processing_item.set_subtitle(Some(&processing_subtitle(
            state,
            self.processing.all_clear(),
        )));
    }

    /// Fetch the values of the profile of `state` once it changes.
    fn fetch_reference(&self, state: &State) {
        if self.reference.borrow().0 == state.profile || state.profile.is_empty() {
            return;
        }
        *self.reference.borrow_mut() = (state.profile.clone(), None);
        self.controls.mark(None);
        let Some(client) = self.client.upgrade() else {
            return;
        };
        let (reference, controls, advanced, equalizer, shown) = (
            self.reference.clone(),
            self.controls.clone(),
            self.advanced.clone(),
            self.equalizer.clone(),
            self.shown.clone(),
        );
        let profile = state.profile.clone();
        glib::spawn_future_local(async move {
            let params = client
                .profile(&profile)
                .await
                .ok()
                .and_then(|json| profile_params(&json));
            if reference.borrow().0 != profile {
                return;
            }
            controls.mark(params.as_ref());
            advanced.sync(&shown.borrow(), params.as_ref());
            reference.borrow_mut().1 = params;
            equalizer.sync(&shown.borrow());
        });
    }
}

/// The actions of the window: the views, the primary menu and the preset
/// just imported. The views and the menu's preset actions act on the
/// controls only, which the client turns off while the daemon is away.
fn actions(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    sidebar: &adw::Sidebar,
    navigation: &adw::NavigationView,
    pages: &Pages,
    daemon: (&Weak<Client>, &Rc<RefCell<State>>),
) -> Vec<gio::SimpleAction> {
    let mut actions = view_actions(app, sidebar, navigation);
    actions.push(protection_action(app, sidebar, navigation, &pages.advanced));
    actions.push(output_focus_action(app, sidebar, &pages.outputs));
    actions.extend(menu_actions(window, &pages.presets, daemon));
    show_preset_action(window, sidebar, navigation, &pages.processing);
    actions
}

pub fn build_window(app: &adw::Application) {
    let updating = Rc::new(Cell::new(false));
    let client = Client::new();
    let dispatch = Rc::downgrade(&client);
    let window = new_window(app, &dispatch);
    let shown = Rc::new(RefCell::new(State::default()));
    let pages = Pages::new(&dispatch, &updating, &shown);
    let navigation = pages.navigation();
    let sidebar = adw::Sidebar::new();
    let cards = pages.cards(&sidebar);
    let content = pages.content(&navigation, &cards);
    let content_page = adw::NavigationPage::new(&content, &tr(PAGES[PROCESSING_PAGE as usize].1));
    let (items, equalizer_icon) = sidebar_items(&sidebar, &window);
    let meters = pages.meters(&window, &sidebar);
    follow_view(&window, &sidebar, &content, &content_page, &meters);
    pages.follow_levels(&sidebar);
    pages.follow_graph(&cards, &items, &shown, &meters);
    pages.narrow_breakpoint(&window);
    // The window owns the PipeWire connection.
    let audio = pages.audio.clone();
    window.connect_destroy(move |_| {
        let _ = &audio;
    });
    let view_actions = actions(
        app,
        &window,
        &sidebar,
        &navigation,
        &pages,
        (&dispatch, &shown),
    );
    let (status_view, status, spinner, detail, start) = status_page();
    let stack = gtk::Stack::new();
    stack.add_named(&split_view(&sidebar, &content_page), Some("controls"));
    stack.add_named(&status_view, Some("status"));
    window.set_content(Some(&stack));
    let [processing_item, ..] = items;
    let followers = Followers::new(
        pages,
        (processing_item, equalizer_icon),
        shown,
        updating,
        dispatch,
    );
    client.attach(Ui {
        window: window.clone(),
        pages: stack,
        status,
        spinner,
        detail,
        start,
        view_actions,
        sync: Box::new(move |state| followers.sync(state)),
        closing: Cell::new(false),
    });
    client.ui().show(Some(Notice::Connecting));
    window.present();
    glib::spawn_future_local(client.follow());
}
