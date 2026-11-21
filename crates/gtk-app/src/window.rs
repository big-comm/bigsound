//! The window: a sidebar of pages, each with its state as the subtitle,
//! beside the page chosen, and a status page in place of both until
//! BigSound's state is read. It opens at once; that state and PipeWire's
//! graph reach the pages as they come.
use crate::advanced::{Advanced, Equalizer};
use crate::audio::Audio;
use crate::cards::Cards;
use crate::client::{Client, Ui};
use crate::controls::Controls;
use crate::devices::Devices;
use crate::hero::Hero;
use crate::home::Home;
use crate::presets::{self, Presets};
use crate::processing::Processing;
use crate::programs::Programs;
use crate::running::Fault;
use crate::silence::{self, ProgramName};
use crate::speak::Speak;
use crate::voice::VoiceLink;
mod meters;
use crate::{about_dialog, n, naming, tr, APP_ID};
use bigsound_audio::{Graph, NodeKind};
use bigsound_core::state::State;
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use meters::{InView, Meters};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// The sidebar's pages, in order: the content stack's name, the title and the
/// icon.
const PAGES: [(&str, &str, &str); 5] = [
    ("home", n("Home"), HOME_ICON),
    ("listen", n("Listen"), LISTEN_ICON),
    ("speak", n("Speak"), "audio-input-microphone-symbolic"),
    ("programs", n("Programs"), "view-app-grid-symbolic"),
    ("cards", n("Devices"), "audio-card-symbolic"),
];
const HOME_PAGE: u32 = 0;
const LISTEN_PAGE: u32 = 1;
const SPEAK_PAGE: u32 = 2;
const PROGRAMS_PAGE: u32 = 3;
const CARDS_PAGE: u32 = 4;
const HOME_ICON: &str = "go-home-symbolic";
const LISTEN_ICON: &str = "audio-speakers-symbolic";
/// Ouvir's subpages, by their navigation tags, from the page itself.
const LISTEN: &[&str] = &["listen"];
const KIND: &[&str] = &["listen", "kind"];
const ADVANCED: &[&str] = &["listen", "taste", "advanced"];
const EQUALIZER: &[&str] = &["listen", "taste", "advanced", "equalizer"];
const OUTPUTS: &[&str] = &["listen", "taste", "outputs"];
/// Falar's subpages, by their navigation tags, from the page itself.
const SPEAK: &[&str] = &["speak"];
const MICROPHONES: &[&str] = &["speak", "speak-more", "microphones"];
/// The icon of a sidebar item whose page shows a fault.
const FAULT_ICON: &str = "dialog-error-symbolic";
/// The subtitle of a page with nothing to say while PipeWire is away.
const NO_SERVICE: &str = "—";

/// A page of the content side: its header bar with the primary menu, and
/// `top` under the header; the page's title in the header when `titled`.
fn content_view(
    content: &impl IsA<gtk::Widget>,
    top: Option<&adw::Banner>,
    titled: bool,
) -> adw::ToolbarView {
    let menu = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .popover(&presets::main_menu())
        .primary(true)
        .tooltip_text(tr("Main menu"))
        .build();
    // Else the button is named after the items of its popover.
    menu.update_property(&[gtk::accessible::Property::Label(&tr("Main menu"))]);
    let header = adw::HeaderBar::builder().show_title(titled).build();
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

/// A navigation of a sidebar item's page and its subpages, each by its tag
/// and title; entering a subpage puts the focus on the way back.
fn navigation(pages: Vec<(&str, String, adw::ToolbarView)>) -> adw::NavigationView {
    let navigation = adw::NavigationView::new();
    for (tag, title, view) in pages {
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

/// The navigations of Ouvir and Falar.
#[derive(Clone)]
struct Navigations {
    listen: adw::NavigationView,
    speak: adw::NavigationView,
}

impl Navigations {
    /// The navigation of the sidebar's `page`, for the two that have one.
    fn of(&self, page: u32) -> Option<&adw::NavigationView> {
        match page {
            LISTEN_PAGE => Some(&self.listen),
            SPEAK_PAGE => Some(&self.speak),
            _ => None,
        }
    }
}

/// Every page of the window, and what they share.
struct Pages {
    presets: Rc<Presets>,
    controls: Rc<Controls>,
    processing: Rc<Processing>,
    advanced: Rc<Advanced>,
    equalizer: Rc<Equalizer>,
    audio: Rc<Audio>,
    /// Ouvir's first card.
    hero: Rc<Hero>,
    outputs: Rc<Devices>,
    /// Microfones, under Falar.
    inputs: Rc<Devices>,
    speak: Rc<Speak>,
    programs: Rc<Programs>,
    home: Rc<Home>,
    /// A program in a sentence of the other pages reads as its strip.
    program_name: ProgramName,
}

impl Pages {
    /// The pages, over `audio` and the state's `client`, Voz over `voice`;
    /// `shown` is the state shown last, which the dialogs read.
    fn new(
        (audio, client, voice): (Rc<Audio>, &Weak<Client>, &Weak<VoiceLink>),
        updating: &Rc<Cell<bool>>,
        shown: &Rc<RefCell<State>>,
    ) -> Self {
        let presets = Presets::new(shown, client);
        let controls = Controls::new(client.clone(), updating.clone());
        let programs = Programs::new(&audio, (client, voice));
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
            processing: Processing::new(&controls, &presets, shown, client, updating),
            hero: Hero::new(&audio, client, &program_name),
            advanced: Rc::new(Advanced::new(&controls, &presets, client, updating)),
            equalizer: Equalizer::new(&controls, client),
            outputs: Devices::new(NodeKind::Sink, (&audio, &program_name), client),
            inputs: Devices::new(NodeKind::Source, (&audio, &program_name), client),
            speak: Speak::new(&audio, client),
            home: Home::new(&audio, (client, shown), &program_name),
            programs,
            presets,
            controls,
            audio,
            program_name,
        }
    }

    /// Ouvir: its first card, the questions about the device in use,
    /// Melhorar o som and Som envolvente, and the way to Ajustar ao meu
    /// gosto.
    fn listen_page(&self) -> gtk::ScrolledWindow {
        crate::home::scrolled_column(
            crate::home::PAGE_TOP,
            &[
                self.hero.root.upcast_ref(),
                self.processing.prompts.upcast_ref(),
                self.processing.cards.upcast_ref(),
                self.processing.taste_row.upcast_ref(),
            ],
        )
    }

    /// Ouvir and its subpages, and Falar and its.
    // shape: declares a view
    fn navigations(&self) -> Navigations {
        let banner = Some(&self.processing.banner);
        let listen = navigation(vec![
            (
                "listen",
                tr("Listen"),
                content_view(&self.listen_page(), banner, true),
            ),
            (
                "kind",
                tr("Type of sound"),
                content_view(&self.processing.kind_page, None, true),
            ),
            (
                "taste",
                tr("Adjust to my taste"),
                content_view(&self.processing.taste_page, None, true),
            ),
            (
                "advanced",
                tr("Advanced settings"),
                content_view(&self.advanced.page, None, true),
            ),
            (
                "equalizer",
                tr("Equalizer"),
                content_view(&self.equalizer.page, None, true),
            ),
            (
                "outputs",
                tr("Sound outputs"),
                content_view(&self.outputs.page, None, true),
            ),
        ]);
        let speak = navigation(vec![
            (
                "speak",
                tr("Speak"),
                content_view(&self.speak.page, None, true),
            ),
            (
                "voice-sound",
                tr("Voice sound"),
                content_view(&self.speak.voice_page, None, true),
            ),
            (
                "speak-more",
                tr("More options"),
                content_view(&self.speak.more_page, None, true),
            ),
            (
                "microphones",
                tr("Microphones"),
                content_view(&self.inputs.page, None, true),
            ),
        ]);
        Navigations { listen, speak }
    }

    /// Dispositivos, whose link to a screen's formats opens the card's
    /// output in Saídas de som.
    fn cards(&self, sidebar: &adw::Sidebar, navigation: &adw::NavigationView) -> Rc<Cards> {
        let (sidebar, navigation, outputs, audio) = (
            sidebar.downgrade(),
            navigation.downgrade(),
            Rc::downgrade(&self.outputs),
            Rc::downgrade(&self.audio),
        );
        Cards::new(&self.audio, move |card| {
            let (Some(sidebar), Some(navigation), Some(outputs), Some(audio)) = (
                sidebar.upgrade(),
                navigation.upgrade(),
                outputs.upgrade(),
                audio.upgrade(),
            ) else {
                return;
            };
            sidebar.set_selected(LISTEN_PAGE);
            navigation.replace_with_tags(OUTPUTS);
            let graph = audio.graph();
            if let Some(graph) = graph.as_ref() {
                outputs.open(card, graph);
            }
        })
    }

    /// The content side: a page per sidebar item, by name.
    fn content(&self, navigations: &Navigations, cards: &Cards) -> gtk::Stack {
        let content = gtk::Stack::new();
        let stack_name = |page: u32| Some(PAGES[page as usize].0);
        // Its own state sentence heads Início, in place of a title.
        content.add_named(
            &content_view(&self.home.page, None, false),
            stack_name(HOME_PAGE),
        );
        content.add_named(&navigations.listen, stack_name(LISTEN_PAGE));
        content.add_named(
            &content_view(&self.programs.page, Some(&self.programs.banner), true),
            stack_name(PROGRAMS_PAGE),
        );
        content.add_named(&navigations.speak, stack_name(SPEAK_PAGE));
        content.add_named(
            &content_view(&cards.page, None, true),
            stack_name(CARDS_PAGE),
        );
        content
    }

    /// The levels of what the page in view shows playing or recorded, and
    /// of nothing while the window is out of sight: a meter taps the device
    /// it reads.
    fn meters(
        &self,
        window: &adw::ApplicationWindow,
        (sidebar, navigations): (&adw::Sidebar, &Navigations),
    ) -> Rc<dyn Fn()> {
        let (window, sidebar, listen, speak_navigation, audio) = (
            window.downgrade(),
            sidebar.downgrade(),
            navigations.listen.downgrade(),
            navigations.speak.downgrade(),
            Rc::downgrade(&self.audio),
        );
        let meters = Meters {
            hero: self.hero.clone(),
            outputs: self.outputs.clone(),
            inputs: self.inputs.clone(),
            programs: self.programs.clone(),
            home: self.home.clone(),
            speak: self.speak.clone(),
        };
        Rc::new(move || {
            let (Some(window), Some(sidebar), Some(listen), Some(speak_navigation), Some(audio)) = (
                window.upgrade(),
                sidebar.upgrade(),
                listen.upgrade(),
                speak_navigation.upgrade(),
                audio.upgrade(),
            ) else {
                return;
            };
            let seen = window.is_visible() && !minimized(&window);
            let view = InView {
                page: seen.then(|| sidebar.selected()),
                listen: listen.visible_page_tag(),
                speak: speak_navigation.visible_page_tag(),
            };
            meters.follow(&view, &audio);
        })
    }

    /// The sound arriving at a node, and the spectrum of Ouvir's output or
    /// of Falar's microphone, reach the page in view.
    fn follow_levels(&self, sidebar: &adw::Sidebar) {
        let (hero, outputs, inputs, programs, home, speak, sidebar) = (
            self.hero.clone(),
            self.outputs.clone(),
            self.inputs.clone(),
            self.programs.clone(),
            self.home.clone(),
            self.speak.clone(),
            sidebar.downgrade(),
        );
        self.audio.connect_level(
            move |node, peak| match sidebar.upgrade().map(|s| s.selected()) {
                Some(HOME_PAGE) => home.level(node, peak),
                Some(LISTEN_PAGE) => {
                    hero.level(node, peak);
                    outputs.level(node, peak);
                }
                Some(SPEAK_PAGE) => {
                    speak.level(node, peak);
                    inputs.level(node, peak);
                }
                Some(PROGRAMS_PAGE) => programs.level(node, peak),
                _ => {}
            },
        );
        let (hero, speak) = (self.hero.clone(), self.speak.clone());
        self.audio.connect_spectrum(move |node, bands| {
            hero.spectrum(node, bands);
            speak.spectrum(node, bands);
        });
    }

    /// Each reading of the graph reaches the mixer pages and the sidebar's
    /// subtitles, then the meters.
    fn follow_graph(
        &self,
        (cards, client): (&Rc<Cards>, &Weak<Client>),
        items: &[adw::SidebarItem; 5],
        shown: &Rc<RefCell<State>>,
        meters: &Rc<dyn Fn()>,
    ) {
        let (client, hero) = (client.clone(), self.hero.clone());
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
        let (home, speak) = (self.home.clone(), self.speak.clone());
        let [home_item, listen_item, input_item, programs_item, cards_item] = items.clone();
        self.audio.connect_graph(move |graph| {
            // BigSound's state first: the pages below read it.
            if let Some(client) = client.upgrade() {
                client.follow(graph);
            }
            outputs.show(graph);
            hero.show(graph);
            inputs.show(graph);
            speak.show(graph);
            programs.show(graph);
            cards.show(graph);
            match graph {
                Some(graph) => {
                    programs_item.set_subtitle(Some(&Programs::summary(graph)));
                    input_item.set_subtitle(Some(&inputs.summary(graph)));
                    cards_item.set_subtitle(Some(&Cards::summary(graph)));
                    processing.set_device_line(naming::described(graph, &shown.borrow().device));
                }
                None => {
                    for item in [&programs_item, &input_item, &cards_item] {
                        item.set_subtitle(Some(NO_SERVICE));
                    }
                    processing.set_device_line(None);
                }
            }
            show_listen_item(&listen_item, (&hero, &outputs), graph, &shown.borrow());
            advanced.show_device(&processing.device_name(&shown.borrow()));
            home.show_graph(graph);
            show_home_item(&home_item, &home);
            let microphone = graph
                .filter(|_| home.unstable())
                .and_then(|graph| Some(naming::naming(graph, graph.default_source()?).short));
            if let Some(microphone) = microphone {
                input_item.set_subtitle(Some(
                    &tr("{device} · unstable").replace("{device}", &microphone),
                ));
            }
            meters();
        });
    }

    /// Below 840 px the tools of the strips keep their icons and lose their
    /// words, the names take the room, the cards of Início and Ouvir stack,
    /// and those of Dispositivos take one column.
    fn narrow_breakpoint(&self, window: &adw::ApplicationWindow, cards: &Rc<Cards>) {
        let breakpoint = adw::Breakpoint::new(
            adw::BreakpointCondition::parse("max-width: 839px")
                .expect("a literal condition parses"),
        );
        breakpoint.add_setter(
            &self.home.cards,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        breakpoint.add_setter(
            &self.processing.cards,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        let narrow = |narrow: bool| {
            let pages = [Rc::downgrade(&self.outputs), Rc::downgrade(&self.inputs)];
            let cards = Rc::downgrade(cards);
            move |_: &adw::Breakpoint| {
                for page in pages.iter().filter_map(Weak::upgrade) {
                    page.set_words(!narrow);
                }
                if let Some(cards) = cards.upgrade() {
                    cards.set_narrow(narrow);
                }
            }
        };
        breakpoint.connect_apply(narrow(true));
        breakpoint.connect_unapply(narrow(false));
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

/// The window itself; a close waits for the writes accepted, then the
/// application stays until Voz's choices per stream are removed.
fn new_window(
    app: &adw::Application,
    client: &Weak<Client>,
    voice: &Weak<VoiceLink>,
) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("BigSound")
        .icon_name(APP_ID)
        .default_width(1000)
        // A 1280x720 screen, the smallest supported, keeps room for a panel.
        .default_height(640)
        .width_request(770)
        .height_request(400)
        .build();
    let (client, voice, app) = (client.clone(), voice.clone(), app.downgrade());
    window.connect_close_request(move |window| match client.upgrade() {
        Some(client) if client.writes_pending() => {
            client.close_when_written();
            glib::Propagation::Stop
        }
        _ => {
            if let (Some(voice), Some(app)) = (voice.upgrade(), app.upgrade()) {
                voice.leave(app.upcast_ref(), window);
            }
            glib::Propagation::Proceed
        }
    });
    window
}

/// The sidebar's items, in the order of [`PAGES`]. A sidebar item takes an
/// icon by name only. A fault shows in place of the icon: a suffix would
/// take the room of the title. Início has a section of its own above the
/// pages of the sound, and Dispositivos one under them.
fn sidebar_items(sidebar: &adw::Sidebar) -> [adw::SidebarItem; 5] {
    let sections = [(); 3].map(|()| adw::SidebarSection::new());
    let items = PAGES.map(|(name, title, icon)| {
        let item = adw::SidebarItem::builder()
            .title(tr(title))
            .icon_name(icon)
            .build();
        let section = match name {
            "home" => &sections[0],
            "cards" => &sections[2],
            _ => &sections[1],
        };
        section.append(item.clone());
        item
    });
    for section in sections {
        sidebar.append(section);
    }
    name_sidebar_rows(sidebar, &items);
    items
}

/// Ouvir's sidebar item: the output in use and its volume, or how many
/// places the sound plays on, and an error icon while something keeps
/// processing from running, which its banner explains.
fn show_listen_item(
    item: &adw::SidebarItem,
    (hero, outputs): (&Hero, &Devices),
    graph: Option<&Graph>,
    state: &State,
) {
    let subtitle = match graph {
        None => NO_SERVICE.to_owned(),
        Some(_) if hero.places() >= 2 => {
            let count = u32::try_from(hero.places()).unwrap_or(u32::MAX);
            gettextrs::ngettext("{count} place", "{count} places", count)
                .replace("{count}", &hero.places().to_string())
        }
        Some(graph) => outputs.summary(graph),
    };
    item.set_subtitle(Some(&subtitle));
    // Without PipeWire there is no runtime to read, which is Início's to say.
    let fault = graph.is_some() && Fault::of(state).is_some();
    item.set_icon_name(Some(if fault { FAULT_ICON } else { LISTEN_ICON }));
}

/// Início's sidebar item: how the sound is, and an error icon while
/// something fails.
fn show_home_item(item: &adw::SidebarItem, home: &Home) {
    let (summary, fault) = home.summary();
    item.set_subtitle(Some(&summary));
    item.set_icon_name(Some(if fault { FAULT_ICON } else { HOME_ICON }));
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
            let Some(row) = row.upgrade() else {
                return;
            };
            let subtitle = item.subtitle().unwrap_or_default();
            let said = if subtitle == NO_SERVICE {
                tr("No sound service")
            } else {
                subtitle.to_string()
            };
            row.update_property(&[gtk::accessible::Property::Description(&said)]);
        });
    }
}

/// Choosing a sidebar item shows its page, and the meters follow the page
/// in view, the subpage of Ouvir or Falar, and the window coming into
/// sight or going out of it.
fn follow_view(
    window: &adw::ApplicationWindow,
    (sidebar, navigations): (&adw::Sidebar, &Navigations),
    (content, content_page): (&gtk::Stack, &adw::NavigationPage),
    meters: &Rc<dyn Fn()>,
) {
    for navigation in [&navigations.listen, &navigations.speak] {
        let subpage = meters.clone();
        navigation.connect_visible_page_notify(move |_| subpage());
    }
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
    navigations: &Navigations,
) -> Vec<gio::SimpleAction> {
    let mut actions = Vec::new();
    // "processing-view" and "output-view" lead to where Ouvir keeps what
    // their pages held: Ouvir itself, and Saídas de som; "input-view" to
    // Falar, which holds what Entrada held.
    for (name, page, tags, accelerator) in [
        ("home-view", HOME_PAGE, &[][..], None),
        ("listen-view", LISTEN_PAGE, LISTEN, Some("<Primary>1")),
        ("processing-view", LISTEN_PAGE, LISTEN, None),
        ("advanced-view", LISTEN_PAGE, ADVANCED, None),
        ("equalizer-view", LISTEN_PAGE, EQUALIZER, None),
        ("output-view", LISTEN_PAGE, OUTPUTS, None),
        ("input-view", SPEAK_PAGE, SPEAK, Some("<Primary>2")),
        ("microphones-view", SPEAK_PAGE, MICROPHONES, None),
        ("programs-view", PROGRAMS_PAGE, &[][..], Some("<Primary>3")),
        ("cards-view", CARDS_PAGE, &[][..], Some("<Primary>4")),
    ] {
        let action = gio::SimpleAction::new(name, None);
        let (sidebar, navigations) = (sidebar.downgrade(), navigations.clone());
        action.connect_activate(move |_, _| {
            let Some(sidebar) = sidebar.upgrade() else {
                return;
            };
            sidebar.set_selected(page);
            if let Some(navigation) = navigations.of(page) {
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
        sidebar.set_selected(LISTEN_PAGE);
        navigation.replace_with_tags(ADVANCED);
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

/// Dispositivos with the focus on "Todas as saídas em mono", where "Ouço de
/// um lado só" leads.
fn mono_action(window: &adw::ApplicationWindow, sidebar: &adw::Sidebar, cards: &Rc<Cards>) {
    let action = gio::SimpleAction::new("mono-view", None);
    let (sidebar, cards) = (sidebar.downgrade(), Rc::downgrade(cards));
    action.connect_activate(move |_, _| {
        let Some(sidebar) = sidebar.upgrade() else {
            return;
        };
        sidebar.set_selected(CARDS_PAGE);
        // Once the page is laid out, so the focus scrolls it into view.
        let cards = cards.clone();
        glib::idle_add_local_once(move || {
            if let Some(cards) = cards.upgrade() {
                cards.focus_mono();
            }
        });
    });
    window.add_action(&action);
}

/// Ouvir with the focus where an action that opens it leads: the parameter
/// is one of the `silence::FOCUS_*` places. The volume of the output in use
/// and Trocar are on Ouvir itself, the cards to check in Saídas de som.
fn output_focus_action(
    app: &adw::Application,
    (sidebar, navigation): (&adw::Sidebar, &adw::NavigationView),
    (hero, outputs): (&Rc<Hero>, &Rc<Devices>),
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new("output-focus", Some(glib::VariantTy::STRING));
    let (sidebar, navigation) = (sidebar.downgrade(), navigation.downgrade());
    let (hero, outputs) = (Rc::downgrade(hero), Rc::downgrade(outputs));
    action.connect_activate(move |_, focus| {
        let (Some(sidebar), Some(navigation), Some(focus)) = (
            sidebar.upgrade(),
            navigation.upgrade(),
            focus.and_then(glib::Variant::str).map(str::to_owned),
        ) else {
            return;
        };
        sidebar.set_selected(LISTEN_PAGE);
        let cards = focus == silence::FOCUS_CARDS;
        navigation.replace_with_tags(if cards { OUTPUTS } else { LISTEN });
        // Once the page is laid out, so the focus scrolls it into view.
        let (hero, outputs) = (hero.clone(), outputs.clone());
        glib::idle_add_local_once(move || {
            let (Some(hero), Some(outputs)) = (hero.upgrade(), outputs.upgrade()) else {
                return;
            };
            match focus.as_str() {
                silence::FOCUS_CARDS => outputs.focus(&focus),
                silence::FOCUS_DEVICES => hero.open_picker(),
                _ => hero.focus_volume(),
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
    pages: &Pages,
    (client, shown): (&Weak<Client>, &Rc<RefCell<State>>),
) -> Vec<gio::SimpleAction> {
    let presets = &pages.presets;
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
    // Open while the state cannot be read too, when a diagnosis matters
    // most; "troubleshoot" is "O que está acontecendo?".
    for (name, troubleshoot) in [("diagnostic-report", false), ("troubleshoot", true)] {
        let help = gio::SimpleAction::new(name, None);
        let (window_ref, client, shown) = (window.downgrade(), client.clone(), shown.clone());
        let (audio, program_name) = (Rc::downgrade(&pages.audio), pages.program_name.clone());
        help.connect_activate(move |_, _| {
            let Some(window) = window_ref.upgrade() else {
                return;
            };
            if troubleshoot {
                crate::report::open_trouble(&window, &client, &audio, &program_name);
            } else {
                crate::report::open_report(&window, (&client, &shown), &audio);
            }
        });
        window.add_action(&help);
    }
    let assistant = gio::SimpleAction::new("ask-assistant", None);
    let (window_ref, audio) = (window.downgrade(), Rc::downgrade(&pages.audio));
    assistant.connect_activate(move |_, _| {
        if let Some(window) = window_ref.upgrade() {
            crate::assistant::open(&window, &audio, None);
        }
    });
    window.add_action(&assistant);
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
        sidebar.set_selected(LISTEN_PAGE);
        navigation.replace_with_tags(KIND);
        processing.reveal_preset(name);
    });
    window.add_action(&action);
}

/// The status page shown until BigSound's state is read: its view, the
/// page, the spinner, the reason to copy and Try again.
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
        .label(tr("Try again"))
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

/// What a state read reaches: the pages, the sidebar's items of Início and
/// Ouvir, and the values of the profile in use, which the sliders mark and
/// Restaurar returns to.
struct Followers {
    updating: Rc<Cell<bool>>,
    audio: Weak<Audio>,
    controls: Rc<Controls>,
    processing: Rc<Processing>,
    hero: Rc<Hero>,
    outputs: Rc<Devices>,
    inputs: Rc<Devices>,
    speak: Rc<Speak>,
    advanced: Rc<Advanced>,
    equalizer: Rc<Equalizer>,
    programs: Rc<Programs>,
    home: Rc<Home>,
    home_item: adw::SidebarItem,
    listen_item: adw::SidebarItem,
    shown: Rc<RefCell<State>>,
}

impl Followers {
    /// What the state reaches: the `pages`, the sidebar's items of Início
    /// and of Ouvir, and `shown`, the state the dialogs read.
    fn new(
        pages: Pages,
        [home_item, listen_item]: [adw::SidebarItem; 2],
        (shown, updating): (Rc<RefCell<State>>, Rc<Cell<bool>>),
    ) -> Self {
        Followers {
            updating,
            audio: Rc::downgrade(&pages.audio),
            controls: pages.controls,
            processing: pages.processing,
            hero: pages.hero,
            outputs: pages.outputs,
            inputs: pages.inputs,
            speak: pages.speak,
            advanced: pages.advanced,
            equalizer: pages.equalizer,
            programs: pages.programs,
            home: pages.home,
            home_item,
            listen_item,
            shown,
        }
    }

    /// Show `state` everywhere, the values of its profile `reference`
    /// marked, with the shared `updating` flag set.
    fn sync(&self, state: &State, reference: Option<&HashMap<String, f64>>) {
        self.updating.set(true);
        self.controls.sync(state);
        self.controls.mark(reference);
        let audio = self.audio.upgrade();
        let graph = audio.as_ref().map(|audio| audio.graph());
        let graph = graph.as_ref().and_then(|graph| graph.as_ref());
        let device_line = graph.and_then(|graph| naming::described(graph, &state.device));
        self.processing.sync(state, device_line);
        self.advanced
            .show_device(&self.processing.device_name(state));
        self.outputs.sync(state);
        self.inputs.sync(state);
        self.speak.sync(state);
        self.advanced.sync(state, reference);
        self.equalizer.sync(state);
        self.programs.sync(state);
        self.hero.sync(state);
        show_listen_item(&self.listen_item, (&self.hero, &self.outputs), graph, state);
        *self.shown.borrow_mut() = state.clone();
        self.home.sync();
        show_home_item(&self.home_item, &self.home);
        self.updating.set(false);
    }
}

/// The actions of the window: the views, the primary menu and the preset
/// just imported. The views and the menu's preset actions act on the
/// controls only, which the client turns off while the state is unread.
fn actions(
    (app, window): (&adw::Application, &adw::ApplicationWindow),
    sidebar: &adw::Sidebar,
    navigations: &Navigations,
    pages: &Pages,
    state: (&Weak<Client>, &Rc<RefCell<State>>),
) -> Vec<gio::SimpleAction> {
    let mut actions = view_actions(app, sidebar, navigations);
    let navigation = &navigations.listen;
    actions.push(protection_action(app, sidebar, navigation, &pages.advanced));
    actions.push(output_focus_action(
        app,
        (sidebar, navigation),
        (&pages.hero, &pages.outputs),
    ));
    actions.extend(menu_actions(window, pages, state));
    show_preset_action(window, sidebar, navigation, &pages.processing);
    actions
}

/// The content beside the sidebar, its pages following the sidebar, the
/// levels and the graph: the navigations of Ouvir and Falar, the sidebar's
/// items and the content's page.
fn follow_pages(
    window: &adw::ApplicationWindow,
    sidebar: &adw::Sidebar,
    pages: &Pages,
    (client, shown): (&Weak<Client>, &Rc<RefCell<State>>),
) -> (Navigations, [adw::SidebarItem; 5], adw::NavigationPage) {
    let navigations = pages.navigations();
    let cards = pages.cards(sidebar, &navigations.listen);
    let content = pages.content(&navigations, &cards);
    let content_page = adw::NavigationPage::new(&content, &tr(PAGES[HOME_PAGE as usize].1));
    let items = sidebar_items(sidebar);
    let meters = pages.meters(window, (sidebar, &navigations));
    follow_view(
        window,
        (sidebar, &navigations),
        (&content, &content_page),
        &meters,
    );
    // Each analyzer reads its spectrum only while its details show.
    let details = meters.clone();
    pages.speak.details().connect_toggled(move |_| details());
    let details = meters.clone();
    pages.hero.details().connect_toggled(move |_| details());
    pages.follow_levels(sidebar);
    pages.follow_graph((&cards, client), &items, shown, &meters);
    pages.narrow_breakpoint(window, &cards);
    mono_action(window, sidebar, &cards);
    (navigations, items, content_page)
}

/// The window, on Falar when `on_input`, else on Início.
pub fn build_window(app: &adw::Application, on_input: bool) {
    let updating = Rc::new(Cell::new(false));
    let audio = Audio::new();
    let client = Client::new(&audio);
    let voice = VoiceLink::new();
    let dispatch = Rc::downgrade(&client);
    let window = new_window(app, &dispatch, &Rc::downgrade(&voice));
    let shown = Rc::new(RefCell::new(State::default()));
    let pages = Pages::new(
        (audio, &dispatch, &Rc::downgrade(&voice)),
        &updating,
        &shown,
    );
    let sidebar = adw::Sidebar::new();
    let (navigations, items, content_page) =
        follow_pages(&window, &sidebar, &pages, (&dispatch, &shown));
    // The window owns the PipeWire connection, BigSound's state and Voz.
    let owned = (pages.audio.clone(), client.clone(), voice);
    window.connect_destroy(move |_| {
        let _ = &owned;
    });
    let state = (&dispatch, &shown);
    let view_actions = actions((app, &window), &sidebar, &navigations, &pages, state);
    let (status_view, status, spinner, detail, again) = status_page();
    let stack = gtk::Stack::new();
    stack.add_named(&split_view(&sidebar, &content_page), Some("controls"));
    stack.add_named(&status_view, Some("status"));
    window.set_content(Some(&stack));
    if on_input {
        sidebar.set_selected(SPEAK_PAGE);
    }
    let [home_item, listen_item, ..] = items;
    let followers = Followers::new(pages, [home_item, listen_item], (shown, updating));
    client.attach(Ui {
        window: window.clone(),
        pages: stack,
        status,
        spinner,
        detail,
        again,
        view_actions,
        sync: Box::new(move |state, reference| followers.sync(state, reference)),
        closing: Cell::new(false),
    });
    window.present();
}
