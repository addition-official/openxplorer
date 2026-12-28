// SPDX-License-Identifier: AGPL-3.0-only
//! Windows drawn in the light colours whatever the app's theme: Properties,
//! as Windows 11 keeps its own light in the dark theme (Settings' "Always
//! show Properties in light colors", PROP-042).
//!
//! GTK styles a whole display at once, so the light look is a second copy
//! of the skin and of GTK's own theme for what the skin leaves unstyled,
//! with its colour tokens under names of their own ([`LIGHT_NAMES`]) and
//! every rule bound to windows of the class [`LIGHT_CLASS`] and what is in
//! them, menus included ([`scoped`]). It is added once the first such
//! window opens. Windows opened from one take the class too
//! ([`light_up`]). High contrast keeps its own colours: no window is light
//! then.

use gtk::gdk;
use gtk::prelude::*;

/// The class of a window drawn in the light colours.
pub(crate) const LIGHT_CLASS: &str = "ox-light";

/// What the light copy's colour names start with.
const LIGHT_NAMES: &str = "light_";

/// `css` as rules for windows of [`LIGHT_CLASS`] alone, its named colours
/// under [`LIGHT_NAMES`]. Keyframes are left out: the ones already loaded
/// serve both.
pub(super) fn scoped(css: &str) -> String {
    let mut out = String::with_capacity(css.len() * 2);
    write_scoped(&without_comments(css), &mut out);
    out
}

fn without_comments(css: &str) -> String {
    let mut code = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        code.push_str(&rest[..start]);
        rest = rest[start..]
            .find("*/")
            .map_or("", |end| &rest[start + end + 2..]);
    }
    code.push_str(rest);
    code
}

fn write_scoped(css: &str, out: &mut String) {
    let mut rest = css.trim_start();
    while !rest.is_empty() {
        let Some(end) = rest.find(['{', ';']) else {
            return;
        };
        if rest.as_bytes()[end] == b';' {
            let statement = &rest[..end];
            if let Some(definition) = statement.strip_prefix("@define-color ") {
                out.push_str("@define-color ");
                out.push_str(LIGHT_NAMES);
                out.push_str(&with_light_names(definition.trim_start()));
                out.push_str(";\n");
            }
            rest = rest[end + 1..].trim_start();
            continue;
        }
        let head = rest[..end].trim();
        let body_end = end + matching_brace(&rest[end..]);
        let body = &rest[end + 1..body_end];
        if head.starts_with("@media") {
            out.push_str(head);
            out.push_str(" {\n");
            write_scoped(body, out);
            out.push_str("}\n");
        } else if !head.starts_with('@') {
            out.push_str(&scoped_selectors(head));
            out.push_str(" {");
            out.push_str(&with_light_names(body));
            out.push_str("}\n");
        }
        rest = rest.get(body_end + 1..).unwrap_or("").trim_start();
    }
}

/// Where the brace that `css` starts with is closed.
fn matching_brace(css: &str) -> usize {
    let mut depth = 0;
    for (at, byte) in css.bytes().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return at;
                }
            }
            _ => {}
        }
    }
    css.len()
}

/// `css`, declarations or a colour's definition, with `@name` as
/// `@light_name`; an `@` inside a word, as in a picture's `check@2.png`,
/// stays.
fn with_light_names(css: &str) -> String {
    let mut out = String::with_capacity(css.len() + css.len() / 8);
    let mut before = ' ';
    for character in css.chars() {
        out.push(character);
        if character == '@' && !(before.is_ascii_alphanumeric() || "-_".contains(before)) {
            out.push_str(LIGHT_NAMES);
        }
        before = character;
    }
    out
}

/// Each selector of `head` twice: for the light window itself, and for
/// what is inside it.
fn scoped_selectors(head: &str) -> String {
    let mut selectors = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (at, byte) in head.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                selectors.push(head[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    selectors.push(head[start..].trim());
    let both = selectors.into_iter().map(|selector| {
        // The class goes after the first element's name, if it has one.
        let name = selector
            .find(|character: char| !(character.is_ascii_alphanumeric() || "-_*".contains(character)))
            .unwrap_or(selector.len());
        let (element, rest) = selector.split_at(name);
        format!("{element}.{LIGHT_CLASS}{rest}, .{LIGHT_CLASS} {selector}")
    });
    both.collect::<Vec<_>>().join(", ")
}

/// Where GTK keeps its own theme's light variant.
const BUILTIN_LIGHT: &str = "/org/gtk/libgtk/theme/Default/Default-light.css";

/// GTK's own theme in its light variant, for light windows; `None` in a GTK
/// that keeps it elsewhere, where no window can be light: what the skin
/// leaves unstyled would stay dark on it.
pub(super) fn builtin_light() -> Option<String> {
    let theme = gtk::gio::resources_lookup_data(BUILTIN_LIGHT, gtk::gio::ResourceLookupFlags::NONE).ok()?;
    let theme = std::str::from_utf8(&theme).ok()?;
    // Its pictures are named from its own folder.
    let folder = BUILTIN_LIGHT.rsplit_once('/')?.0;
    let theme = theme.replace("url(\"assets/", &format!("url(\"resource://{folder}/assets/"));
    Some(scoped(&theme))
}

/// Draws `window`, and every window opened from it, in the light colours
/// from now on.
pub(crate) fn light_up(window: &gtk::Window) {
    window.add_css_class(LIGHT_CLASS);
    follow_opened_windows();
}

/// Draws the light windows open now as the others are.
pub(super) fn put_out() {
    for window in gtk::Window::list_toplevels() {
        window.remove_css_class(LIGHT_CLASS);
    }
}

/// Gives each window of the app that opens over a light one its class.
fn follow_opened_windows() {
    thread_local! {
        static FOLLOWS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if FOLLOWS.replace(true) {
        return;
    }
    gtk::Window::toplevels().connect_items_changed(|windows, position, _, added| {
        for at in position..position + added {
            let Some(window) = windows.item(at).and_downcast::<gtk::Window>() else {
                continue;
            };
            let take_after_parent = |window: &gtk::Window| {
                let parent = window.transient_for();
                if parent.is_some_and(|parent| parent.has_css_class(LIGHT_CLASS)) {
                    window.add_css_class(LIGHT_CLASS);
                }
            };
            take_after_parent(&window);
            window.connect_transient_for_notify(take_after_parent);
        }
    });
}

/// Adds `provider` to `display` at `priority`.
pub(super) fn add(display: &gdk::Display, css: &str, priority: u32) -> gtk::CssProvider {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(css);
    gtk::style_context_add_provider_for_display(display, &provider, priority);
    provider
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: PROP-042
    #[test]
    fn rules_are_bound_to_light_windows_and_their_contents() {
        let css = "/* a { */ window.ox:backdrop .title, button:not(.a, .b) > label { color: @ox_text; }\n\
                   @keyframes in { from { opacity: 0; } }\n\
                   @define-color ox_text mix(@ox_bg, @ox_fg, .5);\n\
                   @media (min-width: 1px) { .x { margin: 0; } }";
        assert_eq!(
            scoped(css),
            "window.ox-light.ox:backdrop .title, .ox-light window.ox:backdrop .title, \
             button.ox-light:not(.a, .b) > label, .ox-light button:not(.a, .b) > label \
             { color: @light_ox_text; }\n\
             @define-color light_ox_text mix(@light_ox_bg, @light_ox_fg, .5);\n\
             @media (min-width: 1px) {\n.x.ox-light, .ox-light .x { margin: 0; }\n}\n"
                .replace(".x.ox-light", ".ox-light.x")
        );
    }

    /// GTK reads the whole light copy without an error.
    ///
    /// parity: PROP-042
    #[gtk::test]
    fn gtk_reads_the_light_copy() {
        for css in [
            builtin_light().expect("GTK's light theme"),
            scoped(super::super::stylesheets::RULES),
            scoped(super::super::stylesheets::palette(
                super::super::Appearance::Light,
            )),
        ] {
            assert!(css.len() > 1000);
            let provider = gtk::CssProvider::new();
            provider.connect_parsing_error(|_, section, error| panic!("{error} at {}", section.to_str()));
            provider.load_from_string(&css);
        }
    }
}
