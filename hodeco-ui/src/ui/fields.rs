//! Shared form-field helpers.
//!
//! Every editable form field follows the same convention used by the
//! Configuration tab: the actual control, a unit selector where applicable,
//! a `was:` hint once the value differs from the loaded value, and a small
//! Reset button that restores that loaded value. New editors should build
//! their fields with these helpers rather than drawing bare inputs.

use crate::theme::{UiTheme, palette};
use crate::ui::size::{self, SizeParts, SizeUnit};
use crate::ui::widgets;
use egui::{Button, ComboBox, DragValue, Label, RichText, TextEdit, TextStyle, Ui};
use std::fmt::Display;
use std::ops::RangeInclusive;
use std::time::Duration;

/// Shows the previous value while a field differs from the loaded value and
/// always offers the same small Reset button used by service parameters.
pub fn previous_hint(ui: &mut Ui, theme: UiTheme, changed: bool, previous: impl Display) -> bool {
    let text = previous.to_string();
    let mut reset = false;
    ui.horizontal(|ui| {
        if changed {
            let chars: Vec<char> = text.chars().collect();
            let shown = if chars.len() > 56 {
                format!("{}…", chars.iter().take(56).collect::<String>())
            } else {
                text.clone()
            };
            ui.add(
                Label::new(
                    RichText::new(format!(
                        "was: {}",
                        if shown.is_empty() {
                            "(empty)".to_string()
                        } else {
                            shown
                        }
                    ))
                    .size(13.5)
                    .color(palette(theme).muted),
                )
                .truncate(),
            )
            .on_hover_text(if text.is_empty() {
                "empty".to_string()
            } else {
                text.clone()
            });
        }
        let response = ui
            .add_enabled(changed, Button::new("Reset").small())
            .on_hover_text("Reset to the loaded value");
        if changed {
            widgets::record_auto_focus_response(ui, &response);
        }
        reset = response.clicked();
    });
    reset
}

/// Draws a control with the shared previous-value/Reset controls.
///
/// `previous` is `None` for items created after the editor opened; in that
/// case Reset stays visibly disabled. `add` mutates the value and the return
/// value reports whether the value changed, including a Reset.
pub fn with_reset<T: Clone + PartialEq>(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut T,
    previous: Option<&T>,
    previous_text: impl FnOnce(&T) -> String,
    add: impl FnOnce(&mut Ui, &mut T),
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let before = value.clone();
        add(ui, value);
        if *value != before {
            changed = true;
        }
        match previous {
            Some(previous) => {
                if previous_hint(ui, theme, *value != *previous, previous_text(previous)) {
                    *value = previous.clone();
                    changed = true;
                }
            }
            None => {
                previous_hint(ui, theme, false, "");
            }
        }
    });
    changed
}

fn text_impl(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut String,
    previous: &str,
    hint: &str,
    width: f32,
    monospace: bool,
) -> bool {
    let previous = previous.to_string();
    with_reset(
        ui,
        theme,
        value,
        Some(&previous),
        |previous| previous.clone(),
        |ui, value| {
            let mut edit = TextEdit::singleline(value)
                .hint_text(hint)
                .desired_width(width);
            if monospace {
                edit = edit.font(TextStyle::Monospace);
            }
            let response = ui.add(edit);
            widgets::record_auto_focus_response(ui, &response);
            widgets::scroll_on_focus(&response);
        },
    )
}

/// Single-line text field with previous value and Reset.
pub fn text(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut String,
    previous: &str,
    hint: &str,
    width: f32,
) -> bool {
    text_impl(ui, theme, value, previous, hint, width, false)
}

/// Single-line text field whose optional previous value may be absent for
/// sub-items created after the editor opened.
pub fn text_opt(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut String,
    previous: Option<&str>,
    hint: &str,
    width: f32,
) -> bool {
    let previous = previous.map(str::to_string);
    with_reset(
        ui,
        theme,
        value,
        previous.as_ref(),
        |previous| previous.clone(),
        |ui, value| {
            let response = ui.add(
                TextEdit::singleline(value)
                    .hint_text(hint)
                    .desired_width(width),
            );
            widgets::record_auto_focus_response(ui, &response);
            widgets::scroll_on_focus(&response);
        },
    )
}

/// Compact single-line text field with an optional previous value and a Reset
/// button that stays inline. The loaded value is shown in the Reset tooltip
/// instead of a separate `was:` label so the field and button always fit even
/// in narrow columns.
pub fn text_opt_fit(
    ui: &mut Ui,
    _theme: UiTheme,
    value: &mut String,
    previous: Option<&str>,
    hint: &str,
    width: f32,
) -> bool {
    let previous = previous.map(str::to_string);
    let mut changed = false;
    ui.horizontal(|ui| {
        let before = value.clone();
        let response = ui.add(
            TextEdit::singleline(value)
                .hint_text(hint)
                .desired_width((width - 72.0).max(80.0)),
        );
        widgets::record_auto_focus_response(ui, &response);
        widgets::scroll_on_focus(&response);
        if *value != before {
            changed = true;
        }
        let changed_from_previous = previous
            .as_deref()
            .is_some_and(|previous| value.as_str() != previous);
        let tooltip = match previous.as_deref() {
            Some(previous) => format!(
                "Reset to the loaded value: {}",
                if previous.is_empty() {
                    "(empty)"
                } else {
                    previous
                }
            ),
            None => "Reset to the loaded value".to_string(),
        };
        let response = ui
            .add_enabled(changed_from_previous, Button::new("Reset").small())
            .on_hover_text(tooltip);
        if changed_from_previous {
            widgets::record_auto_focus_response(ui, &response);
        }
        if response.clicked()
            && let Some(previous) = &previous
        {
            *value = previous.clone();
            changed = true;
        }
    });
    changed
}

/// Monospace single-line text field with previous value and Reset.
pub fn mono_text(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut String,
    previous: &str,
    hint: &str,
    width: f32,
) -> bool {
    text_impl(ui, theme, value, previous, hint, width, true)
}

/// Auto-width text field with previous value and Reset.
pub fn auto_text(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut String,
    previous: &str,
    hint: &str,
    min_width: f32,
    max_width: f32,
) -> bool {
    let previous = previous.to_string();
    with_reset(
        ui,
        theme,
        value,
        Some(&previous),
        |previous| previous.clone(),
        |ui, value| {
            widgets::auto_width_text_edit(ui, value, hint, min_width, max_width);
        },
    )
}

/// Auto-width text field whose optional previous value may be absent for
/// sub-items created after the editor opened.
pub fn auto_text_opt(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut String,
    previous: Option<&str>,
    hint: &str,
    min_width: f32,
    max_width: f32,
) -> bool {
    let previous = previous.map(str::to_string);
    with_reset(
        ui,
        theme,
        value,
        previous.as_ref(),
        |previous| previous.clone(),
        |ui, value| {
            widgets::auto_width_text_edit(ui, value, hint, min_width, max_width);
        },
    )
}

/// Multiline text field with previous value and Reset.
pub fn multiline(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut String,
    previous: &str,
    rows: usize,
    width: f32,
) -> bool {
    let previous = previous.to_string();
    with_reset(
        ui,
        theme,
        value,
        Some(&previous),
        |previous| previous.clone(),
        |ui, value| {
            let response = ui.add(
                TextEdit::multiline(value)
                    .desired_rows(rows)
                    .desired_width(width),
            );
            widgets::record_auto_focus_response(ui, &response);
        },
    )
}

/// Checkbox with previous value and Reset.
pub fn checkbox(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut bool,
    label: &str,
    previous: bool,
) -> bool {
    checkbox_with_hover(ui, theme, value, label, previous, None)
}

/// Checkbox with optional hover text plus previous value and Reset.
pub fn checkbox_with_hover(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut bool,
    label: &str,
    previous: bool,
    hover: Option<&str>,
) -> bool {
    with_reset(
        ui,
        theme,
        value,
        Some(&previous),
        |previous| {
            if *previous {
                "Enabled".to_string()
            } else {
                "Disabled".to_string()
            }
        },
        |ui, value| {
            let response = ui.checkbox(value, label);
            widgets::record_auto_focus_response(ui, &response);
            if let Some(hover) = hover {
                response.on_hover_text(hover);
            }
        },
    )
}

/// Optional numeric field: a checkbox enables a DragValue. Previous/Reset
/// apply to the pair (presence and value).
#[allow(clippy::too_many_arguments)]
pub fn optional_number<T: Copy + PartialEq + Display + egui::emath::Numeric>(
    ui: &mut Ui,
    theme: UiTheme,
    enabled: &mut bool,
    value: &mut T,
    previous: Option<T>,
    label: &str,
    range: RangeInclusive<T>,
    speed: f64,
    hover: Option<&str>,
) -> bool {
    let previous_enabled = previous.is_some();
    let previous_value = previous.unwrap_or(*value);
    let mut state = (*enabled, *value);
    let mut changed = false;
    ui.horizontal(|ui| {
        let before = state;
        let response = ui.checkbox(&mut state.0, label);
        widgets::record_auto_focus_response(ui, &response);
        if let Some(hover) = hover {
            response.on_hover_text(hover);
        }
        if state.0 {
            let response = ui.add(
                DragValue::new(&mut state.1)
                    .range(range.clone())
                    .speed(speed),
            );
            widgets::record_auto_focus_response(ui, &response);
        }
        if state != before {
            changed = true;
        }
        let state_changed = state.0 != previous_enabled
            || (state.0 && previous_enabled && state.1 != previous_value);
        let previous_label = if previous_enabled {
            previous_value.to_string()
        } else {
            "Disabled".to_string()
        };
        if previous_hint(ui, theme, state_changed, previous_label) {
            state = (previous_enabled, previous_value);
            changed = true;
        }
    });
    if changed {
        *enabled = state.0;
        *value = state.1;
    }
    changed
}

/// Optional size field: a checkbox enables a number-plus-unit editor.
/// Previous/Reset apply to the pair (presence and size).
#[allow(clippy::too_many_arguments)]
pub fn optional_size(
    ui: &mut Ui,
    theme: UiTheme,
    enabled: &mut bool,
    value: &mut String,
    previous: Option<&str>,
    label: &str,
    default_text: &str,
    minimum_bytes: u64,
    hover: Option<&str>,
) -> bool {
    let default_text = default_text.to_string();
    let previous_enabled = previous.is_some();
    let previous_value = previous.unwrap_or(&default_text).to_string();
    let mut state = (*enabled, value.clone());
    let mut changed = false;
    ui.horizontal(|ui| {
        let before = state.clone();
        let response = ui.checkbox(&mut state.0, label);
        widgets::record_auto_focus_response(ui, &response);
        if let Some(hover) = hover {
            response.on_hover_text(hover);
        }
        if state.0 {
            size_control(ui, &mut state.1, minimum_bytes);
        }
        if state != before {
            changed = true;
        }
        let state_changed = state.0 != previous_enabled
            || (state.0 && previous_enabled && state.1.trim() != previous_value.trim());
        let previous_label = if previous_enabled {
            previous_value.clone()
        } else {
            "Disabled".to_string()
        };
        if previous_hint(ui, theme, state_changed, previous_label) {
            state = (previous_enabled, previous_value.clone());
            changed = true;
        }
    });
    if changed {
        *enabled = state.0;
        *value = state.1;
    }
    changed
}

/// Duration field rendered as a number plus unit selector, with previous
/// value and Reset.
pub fn duration(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut String,
    previous: &str,
    minimum: Duration,
    allow_millis: bool,
) -> bool {
    let previous = previous.to_string();
    let compare = previous.trim().to_string();
    let mut changed = false;
    ui.horizontal(|ui| {
        let before = value.trim().to_string();
        let control = if allow_millis {
            widgets::duration_editor_millis(ui, value, minimum)
        } else {
            widgets::duration_editor(ui, value, minimum)
        };
        if control || value.trim() != before {
            changed = true;
        }
        if previous_hint(ui, theme, value.trim() != compare, &previous) {
            *value = previous.clone();
            changed = true;
        }
    });
    changed
}

/// Optional duration field: a checkbox enables a number-plus-unit editor.
/// Previous/Reset apply to the pair (presence and duration).
#[allow(clippy::too_many_arguments)]
pub fn optional_duration(
    ui: &mut Ui,
    theme: UiTheme,
    enabled: &mut bool,
    value: &mut String,
    previous: Option<&str>,
    label: &str,
    default_text: &str,
    minimum: Duration,
    allow_millis: bool,
    hover: Option<&str>,
) -> bool {
    let default_text = default_text.to_string();
    let previous_enabled = previous.is_some();
    let previous_value = previous.unwrap_or(&default_text).to_string();
    let mut state = (*enabled, value.clone());
    let mut changed = false;
    ui.horizontal(|ui| {
        let before = state.clone();
        let response = ui.checkbox(&mut state.0, label);
        widgets::record_auto_focus_response(ui, &response);
        if let Some(hover) = hover {
            response.on_hover_text(hover);
        }
        if state.0 {
            if allow_millis {
                widgets::duration_editor_millis(ui, &mut state.1, minimum);
            } else {
                widgets::duration_editor(ui, &mut state.1, minimum);
            }
        }
        if state != before {
            changed = true;
        }
        let state_changed = state.0 != previous_enabled
            || (state.0 && previous_enabled && state.1.trim() != previous_value.trim());
        let previous_label = if previous_enabled {
            previous_value.clone()
        } else {
            "Disabled".to_string()
        };
        if previous_hint(ui, theme, state_changed, previous_label) {
            state = (previous_enabled, previous_value.clone());
            changed = true;
        }
    });
    if changed {
        *enabled = state.0;
        *value = state.1;
    }
    changed
}

pub fn size_control(ui: &mut Ui, value: &mut String, minimum_bytes: u64) -> bool {
    let Some(mut parts) = size::parse_parts(value) else {
        let response = ui.add(
            TextEdit::singleline(value)
                .hint_text("100 KiB")
                .desired_width(160.0),
        );
        widgets::record_auto_focus_response(ui, &response);
        return response.changed();
    };
    let mut changed = false;
    ui.horizontal(|ui| {
        let minimum = if minimum_bytes == 0 { 0 } else { 1 };
        let response = ui.add(
            DragValue::new(&mut parts.amount)
                .range(minimum..=u64::MAX)
                .speed(1.0),
        );
        widgets::record_auto_focus_response(ui, &response);
        let original_unit = parts.unit;
        let mut unit = parts.unit;
        let unit_response = ComboBox::from_id_salt(ui.next_auto_id())
            .selected_text(unit.suffix())
            .width(64.0)
            .show_ui(ui, |ui| {
                for candidate in SizeUnit::ALL {
                    ui.selectable_value(&mut unit, candidate, candidate.suffix());
                }
            });
        widgets::record_auto_focus_response(ui, &unit_response.response);
        let mut clamped = false;
        if minimum_bytes > 0 && parts.amount.saturating_mul(unit.bytes()) < minimum_bytes {
            parts.amount = minimum_bytes.div_ceil(unit.bytes()).max(1);
            clamped = true;
        }
        if response.changed() || unit != original_unit || clamped {
            *value = size::format(SizeParts {
                amount: parts.amount,
                unit,
            });
            changed = true;
        }
    });
    changed
}

/// Size field rendered as a number plus byte unit selector, with previous
/// value and Reset.
pub fn size(
    ui: &mut Ui,
    theme: UiTheme,
    value: &mut String,
    previous: &str,
    minimum_bytes: u64,
) -> bool {
    let previous = previous.to_string();
    let compare = previous.trim().to_string();
    let mut changed = false;
    ui.horizontal(|ui| {
        let before = value.trim().to_string();
        let control = size_control(ui, value, minimum_bytes);
        if control || value.trim() != before {
            changed = true;
        }
        if previous_hint(ui, theme, value.trim() != compare, &previous) {
            *value = previous.clone();
            changed = true;
        }
    });
    changed
}

macro_rules! drag_field {
    ($name:ident, $ty:ty) => {
        /// Numeric field with previous value and Reset.
        pub fn $name(
            ui: &mut Ui,
            theme: UiTheme,
            value: &mut $ty,
            previous: $ty,
            range: RangeInclusive<$ty>,
            speed: f64,
        ) -> bool {
            with_reset(
                ui,
                theme,
                value,
                Some(&previous),
                |previous| previous.to_string(),
                |ui, value| {
                    let response = ui.add(DragValue::new(value).range(range.clone()).speed(speed));
                    widgets::record_auto_focus_response(ui, &response);
                },
            )
        }
    };
}

drag_field!(drag_u8, u8);
drag_field!(drag_u32, u32);
drag_field!(drag_u64, u64);
drag_field!(drag_i64, i64);
