//! BigSound GTK4 + libadwaita frontend.
//!
//! A sidebar of pages, each with its state as the subtitle, beside the page
//! chosen; a status page until the daemon answers. The window opens at
//! once; D-Bus calls are async on the main context, writes are serialized
//! and slider bursts coalesced.
use gettextrs::{bind_textdomain_codeset, bindtextdomain, gettext, textdomain};
use gtk::prelude::*;
use gtk::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

mod advanced;
mod client;
mod controls;
mod daemon;
mod presets;
mod processing;
mod targets;
mod voice;
use client::{Client, Notice, Ui};
use controls::Controls;
use daemon::State;
use presets::Presets;

const APP_ID: &str = "com.bigcommunity.BigSound";
const TEXT_DOMAIN: &str = "bigsound";

/// Set up gettext so every `gettext("...")` lookup resolves against the
/// installed `bigsound.mo` for the current locale. We try the user's
/// `~/.local/share/locale` first (where `scripts/install.sh` puts the
/// catalog) and fall back to the system path `/usr/share/locale` (where
/// the PKGBUILD installs it). English literals in the source are the
/// canonical msgid strings — translations live in `crates/gtk-app/po/`.
fn init_i18n() {
    let _ = textdomain(TEXT_DOMAIN);

    let home = std::env::var("HOME").unwrap_or_default();
    let data_home = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|path| std::path::Path::new(path).is_absolute())
        .unwrap_or_else(|| format!("{home}/.local/share"));
    let user_dir = format!("{data_home}/locale");
    let user_mo = format!("{user_dir}/pt_BR/LC_MESSAGES/bigsound.mo");

    if std::path::Path::new(&user_mo).exists() {
        let _ = bindtextdomain(TEXT_DOMAIN, &user_dir);
    } else {
        let _ = bindtextdomain(TEXT_DOMAIN, "/usr/share/locale");
    }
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

/// Show failed writes in the UI instead of presenting them as successful.
fn show_bus_error(widget: &impl IsA<gtk::Widget>, error: &str) {
    let alert =
        big_gtk_kit::alert::Alert::new(Some(widget), Some(&tr("Audio update failed")), Some(error));
    alert.add_response("close", &tr("Close"));
    alert.set_close_response("close");
    alert.present();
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

/// Build and present the standard libadwaita About window. Contents
/// declared here travel with the binary so the dialog matches the
/// version the user is actually running, regardless of how the package
/// was assembled.
fn show_about_window(parent: &impl IsA<gtk::Widget>) {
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
            "SADIE II, University of York — KU100 HRTF measurements (Apache-2.0)",
            "Linkwitz-Riley — crossover phase coherence",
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

    about.present(Some(parent));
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
    let toasts = adw::ToastOverlay::new();
    let presets = Presets::new(&toasts, &shown, &dispatch);
    let controls = Controls::new(dispatch.clone(), updating.clone());
    let processing = processing::Processing::new(&controls, &presets, &shown, &dispatch, &updating);
    let advanced = Rc::new(advanced::Advanced::new(&controls, &presets));
    let equalizer = advanced::Equalizer::new(&controls, &dispatch);
    let voice = voice::VoicePage::new(dispatch.clone(), updating.clone());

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
    let content = gtk::Stack::new();
    content.add_named(&navigation, Some("processing"));
    content.add_named(&content_view(&voice.page, None), Some("programs"));
    let content_page = adw::NavigationPage::new(&content, &tr("Audio processing"));

    let sidebar = adw::Sidebar::new();
    let section = adw::SidebarSection::new();
    // A sidebar item takes an icon by name only. A fault shows in place of
    // the icon: a suffix would take the room of the title.
    let theme = gtk::IconTheme::for_display(&WidgetExt::display(&window));
    let equalizer_icon = targets::EQUALIZER_ICONS
        .into_iter()
        .find(|name| theme.has_icon(name))
        .unwrap_or(targets::EQUALIZER_ICONS[1]);
    let processing_item = adw::SidebarItem::builder()
        .title(tr("Audio processing"))
        .icon_name(equalizer_icon)
        .build();
    let programs_item = adw::SidebarItem::builder()
        .title(tr("Programs"))
        .icon_name("view-app-grid-symbolic")
        .build();
    section.append(processing_item.clone());
    section.append(programs_item.clone());
    sidebar.append(section);
    {
        let content = content.downgrade();
        let page = content_page.downgrade();
        sidebar.connect_selected_notify(move |sidebar| {
            let (Some(content), Some(page)) = (content.upgrade(), page.upgrade()) else {
                return;
            };
            let (name, title) = match sidebar.selected() {
                1 => ("programs", tr("Programs")),
                _ => ("processing", tr("Audio processing")),
            };
            content.set_visible_child_name(name);
            page.set_title(&title);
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
            0,
            &["processing"][..],
            Some("<Primary>1"),
        ),
        ("advanced-view", 0, &["processing", "advanced"][..], None),
        (
            "equalizer-view",
            0,
            &["processing", "advanced", "equalizer"][..],
            None,
        ),
        ("programs-view", 1, &[][..], Some("<Primary>2")),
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

    // The primary menu's actions; a dialog gives the focus back to where it
    // was when the menu closed.
    let opener = |window: &adw::ApplicationWindow| {
        GtkWindowExt::focus(window).unwrap_or_else(|| window.clone().upcast())
    };
    for name in ["save-preset", "import-preset", "export-preset", "about"] {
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
                "export-preset" => presets.export_menu(&opener),
                _ => show_about_window(&window),
            }
        });
        window.add_action(&action);
        if name != "about" {
            view_actions.push(action);
        }
    }

    let status = adw::StatusPage::new();
    status.set_vexpand(true);
    let status_box = gtk::Box::new(gtk::Orientation::Vertical, 18);
    status_box.set_halign(gtk::Align::Center);
    let spinner = gtk::Spinner::new();
    spinner.set_size_request(32, 32);
    status_box.append(&spinner);
    // Selectable, so the command can be copied into a terminal.
    let command = gtk::Label::new(None);
    command.set_selectable(true);
    command.set_wrap(true);
    command.add_css_class("monospace");
    status_box.append(&command);
    status.set_child(Some(&status_box));
    let status_view = adw::ToolbarView::new();
    status_view.add_top_bar(&adw::HeaderBar::new());
    status_view.set_content(Some(&status));

    let pages = gtk::Stack::new();
    pages.add_named(&split, Some("controls"));
    pages.add_named(&status_view, Some("status"));
    toasts.set_child(Some(&pages));
    window.set_content(Some(&toasts));

    // The values of the profile in use, which the sliders mark and Restaurar
    // returns to, fetched once per profile.
    let reference: Rc<RefCell<Reference>> = Rc::default();
    let sync = Box::new({
        let updating = updating.clone();
        let client = dispatch.clone();
        move |state: &State| {
            updating.set(true);
            controls.sync(state);
            processing.sync(state);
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
            voice.sync(state);

            let fault = state.enabled && !state.faults.is_empty();
            processing_item.set_icon_name(Some(if fault {
                "dialog-error-symbolic"
            } else {
                equalizer_icon
            }));
            processing_item.set_subtitle(Some(&if fault {
                tr("No processing")
            } else if !state.enabled {
                gettextrs::pgettext("processing", "Off")
            } else if state.mode == "auto" {
                tr("On · Automatic")
            } else {
                tr("On · {target}").replace("{target}", &targets::title(&state.profile))
            }));
            programs_item.set_subtitle(Some(&match state.voice_streams.len() {
                0 => tr("No program playing"),
                playing => tr("{count} playing").replace("{count}", &playing.to_string()),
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
        command,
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
