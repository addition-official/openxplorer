// SPDX-License-Identifier: AGPL-3.0-only
//! The saved places that follow items the app renamed or moved: Quick
//! access pins and their order (SIDE-034), Favorites (HOME-036), Gallery's
//! folders, the folder new windows open in, and the folders with a display
//! style of their own.
//!
//! A place that is a moved item, or is inside one, gets its new address
//! and keeps everything else. Only what the settings hold changes; nothing
//! is read from disk or asked of a server.

use super::labels::{bookmark_fallback_label, pin_fallback_label};
use super::model::{Bookmark, SettingsData};
use super::preferences::{favorite_key, gallery_folder_key};
use super::view_properties::may_remember;
use crate::location::{safe_label, MovedItems};

/// Follows every location of `kept` that `key` still accepts at its new
/// address. One that was there already gives way to it.
fn follow_in(moved: &MovedItems, kept: &mut Vec<String>, key: impl Fn(&str) -> Option<String>) {
    let mut followed = Vec::new();
    for uri in kept.iter_mut() {
        if let Some(to) = moved.follow(uri).and_then(|to| key(&to)) {
            uri.clone_from(&to);
            followed.push(to);
        }
    }
    keep_followed(kept, &followed, String::as_str);
}

/// Keeps one of the entries of `kept` at each of the `followed` addresses:
/// two can meet there when one was left from an item that is gone.
fn keep_followed<T>(kept: &mut Vec<T>, followed: &[String], uri_of: impl Fn(&T) -> &str) {
    for uri in followed {
        let mut seen = false;
        kept.retain(|entry| uri_of(entry) != uri || !std::mem::replace(&mut seen, true));
    }
}

/// Has the saved places of `settings` follow the `moved` items, each from
/// where it was to where it is now. True when any changed.
pub(super) fn follow(settings: &mut SettingsData, moved: &MovedItems) -> bool {
    let moves = moved.without_users();
    let before = settings.clone();
    follow_pins(settings, &moves);
    let preferences = &mut settings.preferences;
    follow_in(&moves, &mut preferences.favorites, favorite_key);
    follow_in(&moves, &mut preferences.gallery_folders, gallery_folder_key);
    if let Some(folder) = &mut preferences.startup_folder {
        if let Some(to) = moves.follow(folder) {
            *folder = to;
        }
    }
    let mut followed = Vec::new();
    for view in preferences.folder_views.iter_mut() {
        if let Some(to) = moves.follow(&view.uri).filter(|to| may_remember(to)) {
            view.uri.clone_from(&to);
            followed.push(to);
        }
    }
    keep_followed(&mut preferences.folder_views, &followed, |view| &view.uri);
    *settings != before
}

/// Has the pins follow `moves`, each at its place in Quick access, under
/// the new name of its folder unless the user named the pin. A standard
/// folder shown there without a pin is not one of them.
fn follow_pins(settings: &mut SettingsData, moves: &MovedItems) {
    let mut followed = Vec::new();
    for pin in settings.pins.iter_mut() {
        let Some(to) = moves.follow(&pin.uri) else {
            continue;
        };
        for ordered in settings.quick_order.iter_mut() {
            if *ordered == pin.uri {
                ordered.clone_from(&to);
            }
        }
        *pin = Bookmark {
            label: label_after(pin, &to),
            uri: to.clone(),
        };
        followed.push(to);
    }
    keep_followed(&mut settings.pins, &followed, |pin| &pin.uri);
    keep_followed(&mut settings.quick_order, &followed, String::as_str);
    // A folder of that name unpinned earlier would hide the pin.
    settings.hidden_quick.retain(|hidden| !followed.contains(hidden));
}

/// The label of `pin` once its folder is at `to`: the folder's new name
/// when the pin had its old one, else the user's own. A name too long for a
/// label keeps the old one.
fn label_after(pin: &Bookmark, to: &str) -> String {
    let had_folder_name =
        pin.label == bookmark_fallback_label(&pin.uri) || pin.label == pin_fallback_label(&pin.uri);
    if !had_folder_name {
        return pin.label.clone();
    }
    let name = pin_fallback_label(to);
    safe_label(&name, &pin.label).unwrap_or_else(|_| pin.label.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::location::normalise;

    fn moved(pairs: &[(&str, &str)]) -> MovedItems {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(from, to)| ((*from).to_owned(), (*to).to_owned()))
            .collect();
        MovedItems::new(&pairs)
    }

    fn with_pins(pins: &[(&str, &str)]) -> SettingsData {
        SettingsData {
            pins: pins
                .iter()
                .map(|(uri, label)| Bookmark {
                    uri: (*uri).to_owned(),
                    label: (*label).to_owned(),
                })
                .collect(),
            quick_order: pins.iter().map(|(uri, _)| (*uri).to_owned()).collect(),
            ..SettingsData::default()
        }
    }

    fn pins(settings: &SettingsData) -> Vec<(&str, &str)> {
        settings
            .pins
            .iter()
            .map(|pin| (pin.uri.as_str(), pin.label.as_str()))
            .collect()
    }

    /// parity: SIDE-034
    #[test]
    fn pins_follow_a_folder_and_what_is_above_it_and_keep_their_place() {
        let mut settings = with_pins(&[
            ("file:///home/demo/Plans", "Plans"),
            ("file:///home/demo/Work/Drafts", "My drafts"),
            ("file:///home/demo/Workshop", "Workshop"),
        ]);
        assert!(follow(
            &mut settings,
            &moved(&[
                ("file:///home/demo/Plans", "file:///home/demo/Plans%20(2027)"),
                ("file:///home/demo/Work", "file:///srv/Work%20old"),
            ])
        ));
        let plans = normalise("file:///home/demo/Plans%20(2027)").unwrap();
        assert_eq!(
            pins(&settings),
            [
                (plans.as_str(), "Plans (2027)"),
                ("file:///srv/Work%20old/Drafts", "My drafts"),
                ("file:///home/demo/Workshop", "Workshop"),
            ]
        );
        let order: Vec<&str> = settings.quick_order.iter().map(String::as_str).collect();
        assert_eq!(
            order,
            [
                plans.as_str(),
                "file:///srv/Work%20old/Drafts",
                "file:///home/demo/Workshop"
            ]
        );
    }

    /// Two folders that swapped names in one bulk rename each keep their
    /// own pin.
    ///
    /// parity: SIDE-034
    #[test]
    fn swapped_names_swap_the_pins() {
        let mut settings = with_pins(&[("file:///a/One", "One"), ("file:///a/Two", "Second")]);
        follow(
            &mut settings,
            &moved(&[
                ("file:///a/One", "file:///a/Two"),
                ("file:///a/Two", "file:///a/One"),
            ]),
        );
        assert_eq!(
            pins(&settings),
            [("file:///a/Two", "Two"), ("file:///a/One", "Second")]
        );
    }

    /// parity: SIDE-034
    #[test]
    fn a_pin_left_at_the_new_address_gives_way_and_an_unpinned_name_does_not_hide() {
        let mut settings = with_pins(&[("file:///a/One", "One"), ("file:///a/Two", "Two")]);
        settings.hidden_quick = vec!["file:///a/Two".into(), "file:///a/Three".into()].into();
        follow(&mut settings, &moved(&[("file:///a/One", "file:///a/Two")]));
        assert_eq!(pins(&settings), [("file:///a/Two", "Two")]);
        assert_eq!(settings.quick_order, ["file:///a/Two"]);
        assert_eq!(settings.hidden_quick, ["file:///a/Three"]);
    }

    /// parity: SIDE-034
    #[test]
    fn nothing_changes_for_items_no_place_names() {
        let mut settings = with_pins(&[("file:///a/One", "One")]);
        settings.quick_order.push("file:///a/Documents".into());
        let before = settings.clone();
        for (from, to) in [
            ("file:///a/On", "file:///a/Off"),
            ("file:///a/One/notes.txt", "file:///a/One/plan.txt"),
            ("file:///a/One", "file:///a/One"),
            ("file:///a/Documents", "file:///a/Papers"),
        ] {
            assert!(!follow(&mut settings, &moved(&[(from, to)])), "{from}");
            assert_eq!(settings, before, "{from}");
        }
    }

    /// The other saved places follow in the same way.
    ///
    /// parity: SIDE-034, HOME-036
    #[test]
    fn favorites_gallery_folders_startup_folder_and_styles_follow() {
        let mut settings = SettingsData::default();
        let preferences = &mut settings.preferences;
        preferences.favorites = vec!["file:///a/Work/plan.txt".into()].into();
        preferences.gallery_folders = vec!["file:///a/Work/Photos".into()];
        preferences.startup_folder = Some("file:///a/Work".into());
        let style = preferences.view_in("file:///a/Work", None);
        preferences.remember_view("file:///a/Work", style, super::super::ViewScope::Folder);
        assert!(follow(
            &mut settings,
            &moved(&[("file:///a/Work", "file:///b/Job")])
        ));
        let preferences = &settings.preferences;
        assert_eq!(preferences.favorites, ["file:///b/Job/plan.txt"]);
        assert_eq!(preferences.gallery_folders, ["file:///b/Job/Photos"]);
        assert_eq!(preferences.startup_folder.as_deref(), Some("file:///b/Job"));
        assert_eq!(preferences.folder_views[0].uri, "file:///b/Job");
    }
}
