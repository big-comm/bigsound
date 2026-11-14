//! `bigsound-app`, BigSound's GTK 4 + libadwaita window.
//!
//! A sidebar of pages, each with its state as the subtitle, beside the page
//! chosen; a status page until the daemon answers. The window opens at
//! once.
//!
//! Two sources feed it. Audio processing goes through the BigSound daemon
//! over D-Bus: D-Bus calls are async on the main context, writes are
//! serialized and slider bursts coalesced. The mixer pages read and change
//! PipeWire directly through `bigsound-audio`, without the daemon.
//!
//! Modules:
//!
//! - `daemon`, `client`: the daemon's D-Bus API and the connection that
//!   follows its state, queues writes and shows the status page;
//! - `processing`, `running`, `advanced`, `controls`, `targets`,
//!   `presets`: the Processamento de áudio page, what processing does now,
//!   its advanced settings and equalizer, the sliders and switches of the
//!   chain, the optimizations offered, and saving, importing and exporting
//!   presets;
//! - `audio`, `mixer`, `naming`, `choices`: the PipeWire graph on the main
//!   loop, the mixer strip every volume is drawn with, how devices read,
//!   and dropdowns whose choices can be unavailable;
//! - `programs`, `mpris`: Programas and what media players say they play;
//! - `devices`, `cards`: Saída and Entrada, and Placas e perfis.
use gettextrs::{bind_textdomain_codeset, bindtextdomain, gettext, textdomain};
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

mod advanced;
mod audio;
mod cards;
mod choices;
mod client;
mod controls;
mod daemon;
mod devices;
mod mixer;
mod mpris;
mod naming;
mod presets;
mod processing;
mod programs;
mod running;
mod targets;
use bigsound_audio::NodeKind;
use client::{Client, Notice, Ui};
use controls::Controls;
use daemon::State;
use presets::Presets;

const APP_ID: &str = "com.bigcommunity.BigSound";
const TEXT_DOMAIN: &str = "bigsound";

/// The sidebar's pages, in order: the content stack's name, the title and the
/// icon. The processing icon is the first of `targets::EQUALIZER_ICONS` the
/// theme has.
const PAGES: [(&str, &str, Option<&str>); 5] = [
    ("processing", n("Audio processing"), None),
    ("programs", n("Programs"), Some("view-app-grid-symbolic")),
    ("output", n("Output"), Some("audio-speakers-symbolic")),
    ("input", n("Input"), Some("audio-input-microphone-symbolic")),
    (
        "cards",
        n("Cards and profiles"),
        Some("audio-card-symbolic"),
    ),
];
const PROCESSING_PAGE: u32 = 0;
const PROGRAMS_PAGE: u32 = 1;
const OUTPUT_PAGE: u32 = 2;
const INPUT_PAGE: u32 = 3;
const CARDS_PAGE: u32 = 4;

/// Set up gettext so every `gettext("...")` lookup resolves against the
/// installed `bigsound.mo` for the current locale: the one in the user's
/// data directory (where `scripts/install.sh` puts it) when it holds a
/// catalog for a language of the locale, else the system's
/// `/usr/share/locale` (where the PKGBUILD installs it). English literals
/// in the source are the msgids; translations live in `crates/gtk-app/po/`.
fn init_i18n() {
    let _ = textdomain(TEXT_DOMAIN);
    let user_dir = glib::user_data_dir().join("locale");
    let catalog = format!("{TEXT_DOMAIN}.mo");
    let has_catalog = glib::language_names().iter().any(|language| {
        language != "C"
            && user_dir
                .join(language.as_str())
                .join("LC_MESSAGES")
                .join(&catalog)
                .is_file()
    });
    let dir = if has_catalog {
        user_dir
    } else {
        std::path::PathBuf::from("/usr/share/locale")
    };
    let _ = bindtextdomain(TEXT_DOMAIN, dir);
    let _ = bind_textdomain_codeset(TEXT_DOMAIN, "UTF-8");
}

/// Shorthand for `gettext` to keep call sites compact. The empty string
/// stays empty: gettext would answer it with the catalog's header.
fn tr(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        gettext(s)
    }
}

/// Marks a literal that [`tr`] translates later, so `xgettext --keyword=n`
/// finds it in a constant table.
const fn n(s: &'static str) -> &'static str {
    s
}

/// What a D-Bus error says without the error's name: for a refusal, the
/// daemon's own sentence.
fn cause(error: &zbus::Error) -> String {
    use zbus::DBusError;
    match error {
        zbus::Error::FDO(error) => match error.as_ref() {
            zbus::fdo::Error::ZBus(error) => cause(error),
            error => error
                .description()
                .filter(|text| !text.is_empty())
                .map_or_else(|| error.to_string(), str::to_owned),
        },
        zbus::Error::MethodError(_, Some(detail), _) => detail.clone(),
        error => error.to_string(),
    }
}

/// An alert over `widget` titled `title`: `body`, then `detail` as text the
/// person can select and copy into a report. The caller adds the responses.
fn error_alert(
    widget: &impl IsA<gtk::Widget>,
    title: &str,
    body: Option<&str>,
    detail: &str,
) -> big_gtk_kit::alert::Alert {
    let alert = big_gtk_kit::alert::Alert::new(Some(widget), Some(title), body);
    let label = gtk::Label::builder()
        .label(detail)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .selectable(true)
        .build();
    // A focused label selects all its text, and the dialog passes the focus
    // through it on the way to its responses: the text stays selected only
    // while the label has the focus.
    let focus = gtk::EventControllerFocus::new();
    focus.connect_leave(|focus| {
        if let Some(label) = focus.widget().and_downcast::<gtk::Label>() {
            label.select_region(0, 0);
        }
    });
    label.add_controller(focus);
    alert.set_extra_child(Some(&label));
    alert
}

/// Say that the action `title` names failed, and why: `detail`.
fn show_error(widget: &impl IsA<gtk::Widget>, title: &str, detail: &str) {
    let alert = error_alert(widget, title, None, detail);
    alert.add_response("close", &tr("Close"));
    alert.set_close_response("close");
    alert.present();
}

/// Say that the file the person chose was refused: `title` names the
/// action, `body` the file and what is wrong with it, `detail` the reason
/// to copy. "Choose another" calls `again`; closing gives the focus back to
/// `opener`.
fn refuse_file(
    opener: &gtk::Widget,
    title: &str,
    body: &str,
    detail: &str,
    again: impl FnOnce() + 'static,
) {
    let alert = error_alert(opener, title, Some(body), detail);
    alert.add_response("close", &tr("Close"));
    alert.add_response("again", &tr("Choose another"));
    alert.set_response_appearance("again", adw::ResponseAppearance::Suggested);
    alert.set_default_response(Some("again"));
    alert.set_close_response("close");
    let opener = opener.downgrade();
    alert.choose(move |response| {
        if response == "again" {
            again();
        } else if let Some(opener) = opener.upgrade() {
            opener.grab_focus();
        }
    });
}

/// The local file `file` open for reading, for the daemon to read from; else
/// why not.
async fn open_for_daemon(file: &gio::File) -> Result<zbus::OwnedFd, String> {
    let Some(path) = file.path() else {
        return Err(tr("{uri} is not a file on this computer.").replace("{uri}", &file.uri()));
    };
    let opened = gio::spawn_blocking(move || std::fs::File::open(path))
        .await
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        .map_err(|error| error.to_string())?;
    Ok(zbus::OwnedFd::from(std::os::fd::OwnedFd::from(opened)))
}

/// Say `text` to a screen reader: the outcome of an action that changes
/// nothing in sight. Orca speaks it only from the widget with the focus.
fn announce(widget: &impl IsA<gtk::Widget>, text: &str) {
    widget
        .upcast_ref::<gtk::Widget>()
        .announce(text, gtk::AccessibleAnnouncementPriority::Medium);
}

/// A file dialog titled `title` for the files `filter` takes, opening in
/// Downloads, where a preset or a SOFA file from elsewhere usually lands.
fn file_dialog(title: &str, filter: &gtk::FileFilter) -> gtk::FileDialog {
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(filter);
    let dialog = gtk::FileDialog::builder()
        .title(title)
        .filters(&filters)
        .modal(true)
        .build();
    if let Some(downloads) =
        glib::user_special_dir(glib::UserDirectory::Downloads).filter(|path| path.is_dir())
    {
        dialog.set_initial_folder(Some(&gio::File::for_path(downloads)));
    }
    dialog
}

/// A 44 px tile holding a symbolic icon, as on every row that opens a page.
fn icon_tile(icon: &impl IsA<gio::Icon>) -> gtk::Image {
    gtk::Image::builder()
        .gicon(icon)
        .pixel_size(22)
        .valign(gtk::Align::Center)
        .css_classes(["icon-tile"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

/// The standard libadwaita About dialog, built once per window and
/// presented again: each build leaves memory behind. Contents declared
/// here travel with the binary so the dialog matches the version the user
/// is actually running, regardless of how the package was assembled.
fn about_dialog() -> adw::AboutDialog {
    let comments = tr("System-wide audio processing for BigCommunity. A Rust DSP chain runs inside the output device in use: bass and treble harmonics, stereo width, depth for speakers and headphones, a six-band equalizer and a peak limiter, tuned for laptop speakers, headphones, Bluetooth, TV and desktop speakers. It also cleans the voices of the programs you choose.");

    let about = adw::AboutDialog::builder()
        .application_name("BigSound")
        .application_icon("com.bigcommunity.BigSound")
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("BigCommunity Team")
        .copyright("© 2026 BigCommunity Team")
        .license_type(gtk::License::Gpl30)
        .website("https://communitybig.org")
        .issue_url("https://github.com/big-comm/bigsound/issues")
        .comments(&comments)
        .build();

    // Credit sections appear in insertion order; translation is listed last.
    about.add_credit_section(
        Some(&tr("DSP techniques")),
        &[
            "Aarts/Larsen — psychoacoustic bass synthesis (BigBass)",
            "Aphex / BBE — exciter topology (BigClarity)",
            "Benjamin Bauer (1961) — stereo crossfeed (BigCross)",
            "Robert Bristow-Johnson — RBJ biquad cookbook (all filters)",
            "SADIE II, University of York — KU100 and KEMAR HRTF measurements (Apache-2.0)",
        ],
    );
    about.add_credit_section(
        Some(&tr("Built on")),
        &[
            "PipeWire — modern Linux audio server",
            "GTK 4 + libadwaita — Adwaita-styled UI",
            "zbus — async D-Bus for Rust",
            "Rust",
        ],
    );
    // Translator credits added as a regular section so it doesn't get
    // pinned to the top of the Credits page by libadwaita's special
    // handling of `set_translator_credits`. Empty single-line section.
    about.add_credit_section(Some(&tr("Translation")), &["BigCommunity Team"]);
    about
}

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

fn build_window(app: &adw::Application) {
    let updating = Rc::new(Cell::new(false));
    let client = Client::new();
    let dispatch = Rc::downgrade(&client);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("BigSound")
        .icon_name(APP_ID)
        .default_width(1000)
        .default_height(720)
        .width_request(770)
        .height_request(400)
        .build();
    {
        let client = dispatch.clone();
        window.connect_close_request(move |window| match client.upgrade() {
            Some(client) if client.writes_pending() => {
                client.ui().closing.set(true);
                window.set_cursor_from_name(Some("wait"));
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
    }

    // The state shown last, which the dialogs read.
    let shown = Rc::new(RefCell::new(State::default()));
    let presets = Presets::new(&shown, &dispatch);
    let controls = Controls::new(dispatch.clone(), updating.clone());
    let processing = processing::Processing::new(&controls, &presets, &shown, &dispatch, &updating);
    let advanced = Rc::new(advanced::Advanced::new(
        &controls, &presets, &dispatch, &updating,
    ));
    let equalizer = advanced::Equalizer::new(&controls, &dispatch);

    // Processamento and its subpages.
    let navigation = adw::NavigationView::new();
    for (tag, title, view) in [
        (
            "processing",
            tr("Audio processing"),
            content_view(&processing.page, Some(&processing.banner)),
        ),
        (
            "advanced",
            tr("Advanced settings"),
            content_view(&advanced.page, None),
        ),
        (
            "equalizer",
            tr("Equalizer"),
            content_view(&equalizer.page, None),
        ),
    ] {
        navigation.add(&adw::NavigationPage::with_tag(&view, &title, tag));
    }
    // Entering a subpage puts the focus on the way back.
    navigation.connect_pushed(|navigation| {
        if let Some(back) = navigation
            .visible_page()
            .and_then(|page| back_button(page.upcast_ref()))
        {
            back.grab_focus();
        }
    });
    let audio = audio::Audio::new();
    let outputs = devices::Devices::new(NodeKind::Sink, &audio, &dispatch);
    let inputs = devices::Devices::new(NodeKind::Source, &audio, &dispatch);
    let programs = programs::Programs::new(&audio, &dispatch);
    let sidebar = adw::Sidebar::new();
    let cards = {
        let (sidebar, outputs, weak) = (
            sidebar.downgrade(),
            Rc::downgrade(&outputs),
            Rc::downgrade(&audio),
        );
        cards::Cards::new(&audio, move |card| {
            let (Some(sidebar), Some(outputs), Some(audio)) =
                (sidebar.upgrade(), outputs.upgrade(), weak.upgrade())
            else {
                return;
            };
            sidebar.set_selected(OUTPUT_PAGE);
            let graph = audio.graph();
            if let Some(graph) = graph.as_ref() {
                outputs.open(card, graph);
            }
        })
    };
    let content = gtk::Stack::new();
    let stack_name = |page: u32| Some(PAGES[page as usize].0);
    content.add_named(&navigation, stack_name(PROCESSING_PAGE));
    content.add_named(
        &content_view(&programs.page, Some(&programs.banner)),
        stack_name(PROGRAMS_PAGE),
    );
    content.add_named(&content_view(&outputs.page, None), stack_name(OUTPUT_PAGE));
    content.add_named(&content_view(&inputs.page, None), stack_name(INPUT_PAGE));
    content.add_named(&content_view(&cards.page, None), stack_name(CARDS_PAGE));
    let content_page = adw::NavigationPage::new(&content, &tr(PAGES[PROCESSING_PAGE as usize].1));

    let section = adw::SidebarSection::new();
    // A sidebar item takes an icon by name only. A fault shows in place of
    // the icon: a suffix would take the room of the title.
    let theme = gtk::IconTheme::for_display(&WidgetExt::display(&window));
    let equalizer_icon = targets::EQUALIZER_ICONS
        .into_iter()
        .find(|name| theme.has_icon(name))
        .unwrap_or(targets::EQUALIZER_ICONS[1]);
    let [processing_item, programs_item, output_item, input_item, cards_item] =
        PAGES.map(|(_, title, icon)| {
            let item = adw::SidebarItem::builder()
                .title(tr(title))
                .icon_name(icon.unwrap_or(equalizer_icon))
                .build();
            section.append(item.clone());
            item
        });
    sidebar.append(section);

    // The levels of the strips on the page in view, and of nothing while the
    // window is hidden or minimized: a meter taps the device it reads.
    let meters: Rc<dyn Fn()> = {
        let (window, sidebar, audio) = (
            window.downgrade(),
            sidebar.downgrade(),
            Rc::downgrade(&audio),
        );
        let (outputs, inputs, programs) = (outputs.clone(), inputs.clone(), programs.clone());
        Rc::new(move || {
            let (Some(window), Some(sidebar), Some(audio)) =
                (window.upgrade(), sidebar.upgrade(), audio.upgrade())
            else {
                return;
            };
            // Wayland tells a window it is minimized or out of sight as
            // suspended; MINIMIZED is what other backends say.
            let minimized = window
                .surface()
                .and_downcast::<gtk::gdk::Toplevel>()
                .is_some_and(|toplevel| {
                    toplevel.state().intersects(
                        gtk::gdk::ToplevelState::MINIMIZED | gtk::gdk::ToplevelState::SUSPENDED,
                    )
                });
            let seen = window.is_visible() && !minimized;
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
    };
    {
        let content = content.downgrade();
        let page = content_page.downgrade();
        let meters = meters.clone();
        sidebar.connect_selected_notify(move |sidebar| {
            let (Some(content), Some(page)) = (content.upgrade(), page.upgrade()) else {
                return;
            };
            let (name, title, _) = PAGES[(sidebar.selected() as usize).min(PAGES.len() - 1)];
            content.set_visible_child_name(name);
            page.set_title(&tr(title));
            meters();
        });
    }
    {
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
    {
        let (outputs, inputs, programs, sidebar) = (
            outputs.clone(),
            inputs.clone(),
            programs.clone(),
            sidebar.downgrade(),
        );
        audio.connect_level(
            move |node, peak| match sidebar.upgrade().map(|s| s.selected()) {
                Some(OUTPUT_PAGE) => outputs.level(node, peak),
                Some(INPUT_PAGE) => inputs.level(node, peak),
                Some(PROGRAMS_PAGE) => programs.level(node, peak),
                _ => {}
            },
        );
    }
    {
        let (outputs, inputs, programs, cards, processing, shown, meters) = (
            outputs.clone(),
            inputs.clone(),
            programs.clone(),
            cards.clone(),
            processing.clone(),
            shown.clone(),
            meters.clone(),
        );
        let (output_item, input_item, cards_item, programs_item) = (
            output_item.clone(),
            input_item.clone(),
            cards_item.clone(),
            programs_item.clone(),
        );
        audio.connect_graph(move |graph| {
            outputs.show(graph);
            inputs.show(graph);
            programs.show(graph);
            cards.show(graph);
            let unavailable = tr("No sound server");
            match graph {
                Some(graph) => {
                    programs_item.set_subtitle(Some(&programs::Programs::summary(graph)));
                    output_item.set_subtitle(Some(&outputs.summary(graph)));
                    input_item.set_subtitle(Some(&inputs.summary(graph)));
                    cards_item.set_subtitle(Some(&cards::Cards::summary(graph)));
                    processing.set_device_line(naming::described(graph, &shown.borrow().device));
                }
                None => {
                    for item in [&programs_item, &output_item, &input_item, &cards_item] {
                        item.set_subtitle(Some(&unavailable));
                    }
                    processing.set_device_line(None);
                }
            }
            meters();
        });
    }
    // Below 840 px the tools of the strips keep their icons and lose their
    // words, and the names take the room.
    {
        let breakpoint = adw::Breakpoint::new(
            adw::BreakpointCondition::parse("max-width: 839px")
                .expect("a literal condition parses"),
        );
        let words = |shown: bool| {
            let pages = [Rc::downgrade(&outputs), Rc::downgrade(&inputs)];
            let programs = Rc::downgrade(&programs);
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
        big_gtk_kit::breakpoint::add(&window, breakpoint);
    }
    {
        // The window owns the PipeWire connection.
        let audio = audio.clone();
        window.connect_destroy(move |_| {
            let _ = &audio;
        });
    }
    let sidebar_view = adw::ToolbarView::new();
    sidebar_view.add_top_bar(&adw::HeaderBar::new());
    sidebar_view.set_content(Some(&sidebar));
    let sidebar_page = adw::NavigationPage::new(&sidebar_view, "BigSound");
    let split = adw::NavigationSplitView::builder()
        .sidebar(&sidebar_page)
        .content(&content_page)
        .min_sidebar_width(264.0)
        .max_sidebar_width(264.0)
        .build();

    // The views the shortcuts and the tests open.
    let mut view_actions = Vec::new();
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
        view_actions.push(action);
    }
    // "Proteção contra estouro" under a volume past 100 %: Ajustes avançados,
    // scrolled to the protection, with the focus on its switch.
    {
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
        view_actions.push(action);
    }

    // The primary menu's actions; a dialog gives the focus back to where it
    // was when the menu closed.
    let opener = |window: &adw::ApplicationWindow| {
        GtkWindowExt::focus(window).unwrap_or_else(|| window.clone().upcast())
    };
    for name in ["save-preset", "import-preset", "export-preset"] {
        let action = gio::SimpleAction::new(name, None);
        let (window_ref, presets) = (window.downgrade(), Rc::downgrade(&presets));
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
        view_actions.push(action);
    }
    {
        let action = gio::SimpleAction::new("about", None);
        let (window_ref, about) = (window.downgrade(), std::cell::OnceCell::new());
        action.connect_activate(move |_, _| {
            if let Some(window) = window_ref.upgrade() {
                about.get_or_init(about_dialog).present(Some(&window));
            }
        });
        window.add_action(&action);
    }
    // A preset just imported: Escolher, with its tile focused.
    {
        let action = gio::SimpleAction::new("show-preset", Some(glib::VariantTy::STRING));
        let (sidebar, navigation) = (sidebar.downgrade(), navigation.downgrade());
        let processing = Rc::downgrade(&processing);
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

    let status = adw::StatusPage::new();
    status.set_vexpand(true);
    let status_box = gtk::Box::new(gtk::Orientation::Vertical, 18);
    status_box.set_halign(gtk::Align::Center);
    let spinner = gtk::Spinner::new();
    spinner.set_size_request(32, 32);
    status_box.append(&spinner);
    // Selectable, so the error can be copied into a report.
    let detail = gtk::Label::builder()
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .build();
    status_box.append(&detail);
    let start = gtk::Button::builder()
        .label(tr("Start"))
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();
    status_box.append(&start);
    status.set_child(Some(&status_box));
    let status_view = adw::ToolbarView::new();
    status_view.add_top_bar(&adw::HeaderBar::new());
    status_view.set_content(Some(&status));

    let pages = gtk::Stack::new();
    pages.add_named(&split, Some("controls"));
    pages.add_named(&status_view, Some("status"));
    window.set_content(Some(&pages));

    // The values of the profile in use, which the sliders mark and Restaurar
    // returns to, fetched once per profile.
    let reference: Rc<RefCell<Reference>> = Rc::default();
    let sync = Box::new({
        let updating = updating.clone();
        let client = dispatch.clone();
        let audio = Rc::downgrade(&audio);
        move |state: &State| {
            updating.set(true);
            controls.sync(state);
            processing.sync(
                state,
                audio.upgrade().and_then(|audio| {
                    let graph = audio.graph();
                    graph
                        .as_ref()
                        .and_then(|graph| naming::described(graph, &state.device))
                }),
            );
            outputs.sync(state);
            {
                let reference = reference.borrow();
                advanced.sync(
                    state,
                    reference
                        .1
                        .as_ref()
                        .filter(|_| reference.0 == state.profile),
                );
            }
            equalizer.sync(state);
            programs.sync(state);

            let running = running::Running::of(state);
            let fault = running.blocked() || state.enabled && !state.failed_modules.is_empty();
            processing_item.set_icon_name(Some(if fault {
                "dialog-error-symbolic"
            } else {
                equalizer_icon
            }));
            processing_item.set_subtitle(Some(&match running {
                running::Running::Live if state.mode == "auto" => tr("On · Automatic"),
                running::Running::Live => {
                    tr("On · {target}").replace("{target}", &targets::title(&state.profile))
                }
                _ => running.word(),
            }));
            *shown.borrow_mut() = state.clone();
            updating.set(false);

            if reference.borrow().0 == state.profile || state.profile.is_empty() {
                return;
            }
            *reference.borrow_mut() = (state.profile.clone(), None);
            controls.mark(None);
            let Some(client) = client.upgrade() else {
                return;
            };
            let (reference, controls, advanced, equalizer, shown) = (
                reference.clone(),
                controls.clone(),
                advanced.clone(),
                equalizer.clone(),
                shown.clone(),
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
    });
    let ui = Ui {
        window: window.clone(),
        pages,
        status,
        spinner,
        detail,
        start,
        view_actions,
        sync,
        closing: Cell::new(false),
    };
    ui.show(Some(Notice::Connecting));
    client.attach(ui);
    window.present();
    glib::spawn_future_local(client.follow());
}

fn main() -> glib::ExitCode {
    init_i18n();
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        big_gtk_kit::install();
        let provider = gtk::CssProvider::new();
        provider.load_from_string(include_str!("style.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
    app.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.present();
        } else {
            build_window(app);
        }
    });
    app.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cause_drops_the_error_name() {
        let refused = zbus::Error::FDO(Box::new(zbus::fdo::Error::InvalidArgs(
            "not a BigSound preset: the file is not UTF-8 text".into(),
        )));
        assert_eq!(
            cause(&refused),
            "not a BigSound preset: the file is not UTF-8 text"
        );
        let failed = zbus::Error::FDO(Box::new(zbus::fdo::Error::ZBus(zbus::Error::Failure(
            "no reply".into(),
        ))));
        assert_eq!(cause(&failed), "no reply");
    }
}
