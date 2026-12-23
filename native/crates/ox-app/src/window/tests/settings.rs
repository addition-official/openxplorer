// SPDX-License-Identifier: AGPL-3.0-only
//! Settings as a location of the window: opening it, what stays around
//! it, moving through its views and leaving it, and the layout reset it
//! offers every window.
//!
//! The page itself is tested in `settings_page::tests`.

use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::settings::{Column, ColumnWidth, PreferencesUpdate, Settings};

use crate::app_context::AppContext;
use crate::folder_view::sorting::SortColumn;
use crate::locations::Page;
use crate::settings_page::{Category, SettingsView};
use crate::test_support::harness::{application, descendants, wait_for, wait_until, Fixture, TestWindow};
use crate::test_support::python::python_preference;
use crate::window::tests::file_ops_support::open_dialog;
use crate::window::window_action::WindowAction;

/// How long a test lets the work a tab switch queues run, such as giving
/// the file list its focus back, before it checks where focus is.
const FOCUS_SETTLE_TIME: Duration = Duration::from_millis(300);

/// A window on the standard fixture, with its folder in the first tab and
/// Settings opened with Ctrl+, in a second.
fn window_with_settings_open() -> (Fixture, TestWindow) {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("settings", None);
    (fixture, test)
}

/// The title of the tab in front.
fn active_tab_title(test: &TestWindow) -> String {
    let uri = test.window.current_uri().expect("a tab is in front");
    test.window.imp().locations.borrow().title_for(&uri)
}

/// parity: SET-001, SET-019
#[gtk::test]
fn ctrl_comma_opens_settings_as_a_tab_of_its_own() {
    let (_fixture, test) = window_with_settings_open();

    let keys = application().accels_for_action(&WindowAction::Settings.detailed_name());
    assert_eq!(keys, ["<Control>comma"]);
    assert_eq!(test.window.tab_count(), 2);
    assert_eq!(active_tab_title(&test), "Settings");
    assert!(test.window.shows_settings());
    assert_eq!(test.window.current_uri().as_deref(), Some(Page::Settings.uri()));
    let imp = test.window.imp();
    assert!(imp.navigation_row.is_visible(), "the navigation row stays");
    assert!(imp.search_box.is_visible() && imp.search_box.is_sensitive());
    assert!(
        !imp.side_slot.is_visible(),
        "the navigation pane hides, and the overview has no column"
    );
    assert!(!imp.folder_area.is_visible(), "Settings is where the files were");
    assert!(!imp.command_bar.is_visible(), "no command bar");
    assert!(!imp.status_bar.is_visible(), "no status bar");
    assert!(
        test.window
            .lookup_action("location")
            .is_some_and(|action| action.is_enabled()),
        "the address can be edited on Settings"
    );
}

/// The labels of the crumbs the address bar shows for the tab in front.
fn crumb_labels(test: &TestWindow) -> Vec<String> {
    let uri = test.window.current_uri().expect("a tab is in front");
    let crumbs = test.window.imp().locations.borrow().breadcrumbs(&uri);
    crumbs.into_iter().map(|crumb| crumb.label).collect()
}

/// Whether the window's action `name` is enabled.
fn is_enabled(test: &TestWindow, name: &str) -> bool {
    let action = test.window.lookup_action(name);
    action.is_some_and(|action| action.is_enabled())
}

/// Settings is a location like a folder, as Control Panel is in Windows
/// 11's File Explorer: a category is one crumb below it, Back and Forward
/// step through the views visited and then back to the folder shown
/// before, and Up goes from a category to the overview, where it stops,
/// as on This PC.
///
/// parity: SET-001, SET-019
#[gtk::test]
fn back_forward_and_up_move_through_settings_like_folders() {
    let (fixture, test) = window_with_settings_open();
    let page = test.window.imp().settings_page.get();
    assert_eq!(crumb_labels(&test), ["Settings"]);
    assert!(!is_enabled(&test, "up"), "Up stops at the overview");

    // A click on Appearance on the overview.
    let appearance = SettingsView::Category(Category::Appearance);
    let row = &page.overview_rows()[1];
    row.emit_by_name::<()>("activate", &[]);
    assert_eq!(page.view(), appearance);
    assert_eq!(
        test.window.current_uri().as_deref(),
        Some("ox:settings/appearance")
    );
    assert_eq!(crumb_labels(&test), ["Settings", "Appearance"]);
    assert_eq!(active_tab_title(&test), "Appearance");

    test.activate("back", None);
    assert_eq!(page.view(), SettingsView::Overview);
    assert_eq!(test.window.current_uri().as_deref(), Some(Page::Settings.uri()));

    test.activate("back", None);
    test.wait_for_listing("the folder shown before Settings");
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    assert!(!test.window.shows_settings());
    assert_eq!(test.window.tab_count(), 2, "in the same tab");
    assert!(test.window.imp().command_bar.is_visible());

    test.activate("forward", None);
    assert!(test.window.shows_settings());
    assert_eq!(page.view(), SettingsView::Overview);
    test.activate("forward", None);
    assert_eq!(page.view(), appearance);

    test.activate("up", None);
    assert_eq!(page.view(), SettingsView::Overview);
    assert_eq!(crumb_labels(&test), ["Settings"]);
    assert!(!is_enabled(&test, "up"));
}

/// A page one of a category's rows opens is a location below the
/// category, and the crumbs lead back through both.
///
/// parity: SET-019
#[gtk::test]
fn a_page_a_row_opens_is_a_location_below_its_category() {
    let (_fixture, test) = window_with_settings_open();

    test.window
        .navigate("ox:settings/search/indexed-folders")
        .expect("the Indexed folders page");

    assert_eq!(crumb_labels(&test), ["Settings", "Search", "Indexed folders"]);
    test.activate("up", None);
    assert_eq!(
        test.window.imp().settings_page.view(),
        SettingsView::Category(Category::Search)
    );
}

/// Typing the name of Settings in the address bar opens it in the tab in
/// front, as any other location; a folder's path typed there leaves it
/// for that folder, in the same tab; and so does a place of the
/// navigation pane.
///
/// parity: SET-001, NAV-026
#[gtk::test]
fn settings_typed_in_the_address_bar_opens_in_the_tab_in_front() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());

    test.window.submit_address("Settings");
    wait_until("Settings", || test.window.shows_settings());
    assert_eq!(test.window.tab_count(), 1);
    assert_eq!(test.window.current_uri().as_deref(), Some(Page::Settings.uri()));

    test.window.submit_address("settings / appearance");
    wait_until("Appearance", || {
        test.window.current_uri().as_deref() == Some("ox:settings/appearance")
    });

    test.window.submit_address(&fixture.root().to_string_lossy());
    wait_until("the folder typed on Settings", || {
        test.window.current_uri() == Some(fixture.uri())
    });
    assert!(!test.window.shows_settings());
    assert_eq!(test.window.tab_count(), 1);

    test.window.submit_address("settings:");
    wait_until("Settings by its address", || test.window.shows_settings());
    test.window
        .navigate(&fixture.uri())
        .expect("a place of the navigation pane");
    assert!(!test.window.shows_settings());
    assert_eq!(test.window.tab_count(), 1);
}

/// A split tab taken to Settings shows the one Settings page in place of
/// both panes, and Back shows both panes again: Settings is never a pane
/// of its own.
///
/// parity: SET-001
#[gtk::test]
fn settings_in_a_split_tab_takes_the_place_of_both_panes() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.split_tab(None).expect("a second pane");
    let imp = test.window.imp();
    assert!(imp.end_pane_column.is_visible(), "the tab is split");

    test.window.navigate("settings:").expect("Settings");
    assert!(test.window.shows_settings());
    assert!(!imp.folder_area.is_visible());
    test.window
        .split_tab(Some("settings:"))
        .expect("no pane for Settings");
    assert_eq!(test.window.tab_count(), 1);

    test.activate("back", None);
    test.wait_for_listing("the folder shown before Settings");
    assert!(!test.window.shows_settings());
    assert!(imp.end_pane_column.is_visible(), "both panes are back");
}

/// As Control Panel in Windows 11's File Explorer: the navigation pane
/// hides while the tab is at Settings; beside a category a column takes
/// its slot, "Settings" first, which leads to the overview, then the
/// categories with the one shown marked. A click or Enter opens an entry,
/// and the navigation pane is back, as it was, with the folder.
///
/// parity: SET-001, SET-003
#[gtk::test]
fn a_column_of_categories_takes_the_navigation_panes_place() {
    let (fixture, test) = window_with_settings_open();
    let imp = test.window.imp();
    let width = imp.workspace.position();

    test.window
        .navigate("ox:settings/appearance")
        .expect("Appearance");
    assert!(imp.side_slot.is_visible());
    assert!(imp.settings_column.is_mapped() && !imp.sidebar.is_mapped());
    assert_eq!(imp.workspace.position(), width, "at the pane's width");
    let rows = test.window.settings_column_rows();
    let names: Vec<String> = rows
        .iter()
        .flat_map(descendants::<gtk::Label>)
        .map(|label| label.text().to_string())
        .collect();
    assert_eq!(names[..3], ["Settings", "General", "Appearance"]);
    assert_eq!(names.len(), 10);
    let marked: Vec<usize> = (0..rows.len())
        .filter(|at| rows[*at].has_css_class("current"))
        .collect();
    assert_eq!(marked, [2], "Appearance is marked");

    rows[4].emit_by_name::<()>("activate", &[]);
    assert_eq!(test.window.current_uri().as_deref(), Some("ox:settings/files"));
    rows[0].emit_by_name::<()>("activate", &[]);
    assert_eq!(test.window.current_uri().as_deref(), Some(Page::Settings.uri()));
    assert!(!imp.side_slot.is_visible(), "no column on the overview");

    test.window.navigate(&fixture.uri()).expect("the folder");
    assert!(imp.sidebar.is_mapped(), "the navigation pane is back");
    assert_eq!(imp.workspace.position(), width);
}

/// The hint that the settings search moved to the search box shows the
/// first time Settings opens, and never again once Settings was left; a
/// profile new with this start of the app never sees it.
///
/// parity: SET-004
#[gtk::test]
fn the_search_hint_shows_once_and_not_in_a_new_profile() {
    let (_fixture, test) = window_with_settings_open();
    let hint = test.window.imp().search_hint.get();
    assert!(hint.is_visible());
    let texts: Vec<String> = descendants::<gtk::Label>(&hint)
        .iter()
        .map(|label| label.text().to_string())
        .collect();
    assert_eq!(texts, ["Search has moved here."]);
    let search = test.window.search_box();
    assert!(search.has_css_class("hinted"), "the search box is lit");
    let focus = GtkWindowExt::focus(&test.window).expect("something has the keyboard");
    assert!(!focus.is_ancestor(&hint) && !focus.is_ancestor(search));

    test.activate("previous-tab", None);
    assert!(!hint.is_visible(), "leaving Settings puts it away");
    assert!(!search.has_css_class("hinted"));
    test.activate("settings", None);
    assert!(!hint.is_visible(), "for good");
    let context = test.context.clone();
    wait_until("the choice to be saved", || {
        context.settings_data().preferences.settings_search_hint_seen
    });

    let fixture = Fixture::standard();
    let fresh = TestWindow::open_prepared(&fixture.uri(), AppContext::skip_search_hint_in_a_new_profile);
    fresh.activate("settings", None);
    assert!(!fresh.window.imp().search_hint.is_visible());
}

/// A click on the Settings page takes the keyboard out of the search box,
/// as a click in a folder's files does; the search typed and its results
/// stay.
///
/// parity: SET-004
#[gtk::test]
fn a_click_on_the_settings_page_takes_the_keyboard_from_the_search_box() {
    let (_fixture, test) = window_with_settings_open();
    let page = test.window.imp().settings_page.get();
    test.window.search_settings("zoom");
    test.activate("search", None);
    let entry = test.window.search_box().entry();
    assert!(entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN));

    let controllers = page.observe_controllers();
    let click = controllers
        .iter::<gtk::glib::Object>()
        .filter_map(Result::ok)
        .find_map(|controller| controller.downcast::<gtk::GestureClick>().ok())
        .expect("the page hears clicks");
    click.emit_by_name::<()>("pressed", &[&1_i32, &40.0_f64, &40.0_f64]);

    assert!(!entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN));
    assert!(page.has_focus(), "Settings as a whole has the keyboard");
    assert_eq!(page.search_text(), "zoom", "the search stays");
}

/// The chevron after the Settings crumb lists the nine categories, the
/// one shown in bold, as a folder crumb's chevron lists its subfolders;
/// a category's chevron lists the pages its rows open, and a page that
/// leads nowhere has no menu.
///
/// parity: SET-019, NAV-020
#[gtk::test]
fn the_settings_crumbs_chevron_lists_the_categories() {
    use crate::window::crumb_menus::settings_menu;
    use crate::window::menu_popover::MenuEntry;

    let listed = |view: SettingsView, shown: &str| -> Vec<(String, String, bool)> {
        let entries = settings_menu(view, shown).into_iter();
        entries
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) => {
                    let target = item.target.and_then(|target| target.get::<String>());
                    Some((item.label, target.unwrap_or_default(), item.emphasised))
                }
                MenuEntry::Divider => None,
            })
            .collect()
    };
    let categories = listed(SettingsView::Overview, "ox:settings/appearance");
    let labels: Vec<&str> = categories.iter().map(|(label, ..)| label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "General",
            "Appearance",
            "Menus & shortcuts",
            "Files & folders",
            "ZIP & archives",
            "Confirmations",
            "Search",
            "Default apps",
            "About"
        ]
    );
    assert_eq!(categories[1].1, "ox:settings/appearance");
    let bold: Vec<&str> = categories
        .iter()
        .filter(|(.., bold)| *bold)
        .map(|(label, ..)| label.as_str())
        .collect();
    assert_eq!(bold, ["Appearance"], "the category shown is bold");
    let pages = listed(SettingsView::Category(Category::Search), "");
    assert_eq!(
        pages,
        [(
            "Indexed folders".to_owned(),
            "ox:settings/search/indexed-folders".to_owned(),
            false
        )]
    );
    assert!(listed(SettingsView::Category(Category::Appearance), "").is_empty());
}

/// The search box of the navigation row searches the settings while
/// Settings is shown, and the folder is not searched.
///
/// parity: SET-004, SET-019
#[gtk::test]
fn the_search_box_searches_the_settings_while_settings_is_shown() {
    let (_fixture, test) = window_with_settings_open();
    let page = test.window.imp().settings_page.get();
    let entry = test.window.search_box().entry();
    assert_eq!(entry.placeholder_text().as_deref(), Some("Search Settings"));

    entry.set_text("zoom");

    assert!(!test.window.is_searching(), "no folder is searched");
    let pages = descendants::<gtk::Stack>(&page);
    let shown = pages.iter().find(|stack| stack.has_css_class("settings-pages"));
    let shown = shown.and_then(gtk::Stack::visible_child_name);
    assert_eq!(shown.as_deref(), Some("search-results"));

    entry.set_text("");
    assert_eq!(page.view(), SettingsView::Overview, "the overview is back");

    test.activate("previous-tab", None);
    assert!(
        entry
            .placeholder_text()
            .is_some_and(|text| text != "Search Settings"),
        "a folder's own search again"
    );
}

/// Arrow keys, Escape and typing reach Settings at once, not the file
/// list the Settings tab hides.
///
/// parity: SET-019
#[gtk::test]
fn opening_settings_moves_keyboard_focus_into_the_page() {
    let (_fixture, test) = window_with_settings_open();

    wait_for(FOCUS_SETTLE_TIME);

    let focus = GtkWindowExt::focus(&test.window).expect("a widget has keyboard focus");
    let page = test.window.imp().settings_page.get();
    assert!(
        focus.is_ancestor(&page),
        "the focus is on a {}, outside Settings",
        focus.type_()
    );
}

/// parity: SET-019
#[gtk::test]
fn an_open_settings_tab_is_shown_again() {
    let (_fixture, test) = window_with_settings_open();
    test.activate("new-tab", None);
    test.wait_for_listing("the new tab");

    test.activate("default-file-explorer", None);

    assert_eq!(test.window.tab_count(), 3, "no second Settings tab");
    assert!(test.window.shows_settings());
    assert_eq!(
        test.window.imp().settings_page.view(),
        SettingsView::Category(Category::DefaultApps),
        "More > Default file explorer… opens Default apps"
    );
}

#[gtk::test]
fn other_tabs_show_the_browsing_area_again() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let folder_tab = test.active_tab().expect("the folder's tab");
    test.activate("settings", None);

    test.activate_tab(folder_tab);

    assert!(!test.window.shows_settings());
    let imp = test.window.imp();
    assert!(imp.navigation_row.is_visible());
    assert!(imp.status_bar.is_visible());
    assert!(test
        .window
        .lookup_action("location")
        .is_some_and(|action| action.is_enabled()));
}

/// Settings had keyboard focus; the files Back returns to take it back,
/// rather than the first sidebar row GTK would hand it to.
///
/// parity: SET-019
#[gtk::test]
fn back_to_the_folder_gives_the_file_list_keyboard_focus_again() {
    let (_fixture, test) = window_with_settings_open();

    test.activate("back", None);
    test.wait_for_listing("the folder shown before Settings");
    wait_for(FOCUS_SETTLE_TIME);

    assert!(!test.window.shows_settings());
    assert!(
        test.window.folder_pane().view_has_focus(),
        "the file list has keyboard focus"
    );
}

/// Closing the Settings tab closes it like any tab; closing the window's
/// only tab closes the window, whatever it shows.
///
/// parity: SET-001
#[gtk::test]
fn closing_the_settings_tab_shows_the_tab_before_it() {
    let (fixture, test) = window_with_settings_open();

    test.activate("close-tab", None);

    assert_eq!(test.window.tab_count(), 1);
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    assert!(!test.window.shows_settings());
}

/// A Settings tab left for another tab keeps its search: the folder's
/// tab does not show it, and the Settings tab shown again shows the text
/// and its results. Settings opened again after its tab was closed
/// starts with an empty search.
///
/// parity: SET-019
#[gtk::test]
fn a_closed_settings_tab_opens_again_with_an_empty_search() {
    let (_fixture, test) = window_with_settings_open();
    let page = test.window.imp().settings_page.get();
    test.window.search_settings("zoom");

    assert_eq!(page.search_text(), "zoom");
    test.activate("previous-tab", None);
    assert_eq!(page.search_text(), "", "the folder's tab has its own search");
    assert!(!test.window.is_searching(), "the folder is not searched");
    test.activate("next-tab", None);
    assert_eq!(page.search_text(), "zoom", "a tab switch keeps the search");
    let pages = descendants::<gtk::Stack>(&page);
    let shown = pages.iter().find(|stack| stack.has_css_class("settings-pages"));
    let shown = shown.and_then(gtk::Stack::visible_child_name);
    assert_eq!(shown.as_deref(), Some("search-results"), "with its results");

    test.activate("close-tab", None);
    assert!(!test.window.shows_settings());
    test.activate("settings", None);

    assert_eq!(page.search_text(), "");
}

/// Switching to the Settings tab from the file list leaves the keyboard
/// in Settings, not nowhere.
#[gtk::test]
fn switching_from_the_list_to_the_settings_tab_keeps_its_keyboard() {
    let (_fixture, test) = window_with_settings_open();
    test.activate("search", None);
    test.activate("previous-tab", None);
    test.window.folder_pane().focus_view();
    assert!(test.window.folder_pane().view_has_focus());

    test.activate("next-tab", None);

    assert!(test.window.shows_settings());
    let page = test.window.imp().settings_page.get();
    let focus = GtkWindowExt::focus(&test.window).expect("something has focus");
    assert!(focus.is_ancestor(&page), "the focus is in Settings");
}

#[gtk::test]
fn ctrl_f_on_the_settings_tab_focuses_the_search_box() {
    let (_fixture, test) = window_with_settings_open();

    test.activate("search", None);

    let focus = GtkWindowExt::focus(&test.window).expect("something has focus");
    let search = test.window.search_box();
    assert!(focus.is_ancestor(search), "the search box has the keyboard");
}

#[gtk::test]
fn settings_typed_in_the_address_bar_opens_a_folder_called_settings() {
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Settings")).expect("a folder called Settings");
    let test = TestWindow::open(&fixture.uri());

    test.window.submit_address("Settings");

    let folder = fixture.uri_of("Settings");
    wait_until("the Settings folder", || {
        test.window.current_uri().as_ref() == Some(&folder)
    });
    assert!(!test.window.shows_settings());
    let typed_uri = test.window.resolve_address(Page::Settings.uri()).ok();
    assert_eq!(
        typed_uri.as_deref(),
        Some(Page::Settings.uri()),
        "ox:settings still opens it"
    );
}

/// Settings > Appearance > "Reset" returns every window's sidebar and
/// columns to their default widths, and saves the Python app's layout
/// (`resetLayout`: a 210 px sidebar and no column widths).
///
/// parity: SET-015, VIEW-046, SET-005
#[gtk::test]
fn reset_returns_every_windows_sidebar_to_its_default_width() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let beside = test.open_beside(&fixture.uri());
    let widened = PreferencesUpdate {
        sidebar_width: Some(320.0),
        column_widths: Some(vec![ColumnWidth {
            column: Column::Name,
            pixels: 400.0,
        }]),
        ..PreferencesUpdate::default()
    };
    Settings::open(test.settings_directory())
        .update_preferences(&widened)
        .expect("the test settings take a layout");
    for window in [&test.window, &beside.window] {
        window.imp().workspace.set_position(320);
    }

    test.activate("reset-layout", None);

    for window in [&test.window, &beside.window] {
        assert_eq!(window.imp().workspace.position(), 210);
        let details = window.folder_pane().details();
        let name = details.column(SortColumn::Name).expect("a Name column");
        assert!(name.expands(), "Name fills the space again");
    }
    let directory = test.settings_directory();
    wait_until("the default layout to be saved", || {
        let saved = Settings::open(directory).data().preferences.clone();
        saved.sidebar_width == Some(210) && saved.column_widths.is_none_or(|widths| widths.is_empty())
    });
    assert_eq!(python_preference(directory, "sidebarWidth"), "210");
    assert_eq!(python_preference(directory, "columnWidths"), "{}");
}

/// "Read license & source information" shows the copyright, where the
/// source is and the AGPL, in a dialog that fits the window and scrolls.
///
/// parity: SET-009
#[gtk::test]
fn the_license_dialog_shows_the_copyright_the_source_and_the_agpl() {
    let (_fixture, test) = window_with_settings_open();

    test.activate("license", None);

    let dialog = open_dialog(&test);
    assert_eq!(dialog.title_text(), "OpenXplorer · License & source");
    let text = dialog.message_text();
    assert!(
        text.starts_with("Copyright (c) 2026 OpenXplorer contributors."),
        "{text}"
    );
    assert!(text.contains("https://github.com/AKolenda/openxplorer, tag v"));
    assert!(dialog
        .scrolled_text()
        .contains("GNU AFFERO GENERAL PUBLIC LICENSE"));
    wait_until("the dialog to have its size", || dialog.height() > 0);
    assert!(
        dialog.height() < test.window.height(),
        "the licence scrolls in the dialog"
    );
    dialog.press("OK");
}
