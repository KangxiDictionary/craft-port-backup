// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared helpers for file-manager style keyboard navigation.

use gtk::prelude::*;

/// Whether the given focus widget is a text input, where list shortcuts must
/// not steal Space, Enter, Home or the arrow keys.
pub fn is_text_input(focus: Option<&gtk::Widget>) -> bool {
    focus.is_some_and(|widget| {
        widget.is::<gtk::Text>()
            || widget.is::<gtk::Entry>()
            || widget.is::<gtk::SpinButton>()
            || widget.is::<gtk::TextView>()
            || widget.is::<gtk::SearchEntry>()
    })
}

/// Whether a button-like widget has focus, so Space/Enter should activate it
/// instead of the list.
pub fn is_button(focus: Option<&gtk::Widget>) -> bool {
    focus.is_some_and(|widget| {
        widget.is::<gtk::Button>()
            || widget.is::<gtk::ToggleButton>()
            || widget.is::<gtk::CheckButton>()
            || widget.is::<gtk::Switch>()
            || widget.is::<gtk::MenuButton>()
    })
}

/// Whether a focused text input is empty, so list shortcuts can still act
/// without stealing spaces from an actual search query.
pub fn text_input_is_empty(focus: Option<&gtk::Widget>) -> bool {
    let Some(widget) = focus else {
        return false;
    };

    if let Some(entry) = widget.downcast_ref::<gtk::SearchEntry>() {
        return entry.text().is_empty();
    }

    if let Some(entry) = widget.downcast_ref::<gtk::Entry>() {
        return entry.text().is_empty();
    }

    if let Some(text) = widget.downcast_ref::<gtk::Text>() {
        return text.buffer().text().is_empty();
    }

    false
}

/// Whether the focus widget lives inside a view switcher (bottom tab bar).
pub fn is_in_view_switcher(focus: Option<&gtk::Widget>) -> bool {
    let mut current = focus.cloned();

    while let Some(widget) = current {
        if widget.is::<libadwaita::ViewSwitcherBar>() {
            return true;
        }

        current = widget.parent();
    }

    false
}
