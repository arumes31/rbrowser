//! One look for every egui widget, following Firefox's dark Proton theme: rounded popups
//! with a soft shadow, flat menu items that light up on hover, translucent buttons and the
//! cyan accent for focus, selection and checked boxes.

use eframe::egui::{self, Color32, CornerRadius, Margin, Shadow, Stroke, Theme, vec2};

pub const POPUP_BG: Color32 = Color32::from_rgb(0x42, 0x41, 0x4d);
pub const POPUP_BORDER: Color32 = Color32::from_rgb(0x52, 0x52, 0x5e);
pub const ITEM_HOVER: Color32 = Color32::from_rgb(0x52, 0x52, 0x5e);
pub const ITEM_ACTIVE: Color32 = Color32::from_rgb(0x5b, 0x5b, 0x66);
pub const FIELD_BG: Color32 = Color32::from_rgb(0x1c, 0x1b, 0x22);
pub const TEXT: Color32 = Color32::from_rgb(0xfb, 0xfb, 0xfe);
pub const ACCENT: Color32 = Color32::from_rgb(0x00, 0xdd, 0xff);

/// Applies the theme. The browser is always dark, whatever the Windows setting.
pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(Theme::Dark);
    ctx.style_mut_of(Theme::Dark, style);
}

fn style(s: &mut egui::Style) {
    let v = &mut s.visuals;
    v.dark_mode = true;
    v.override_text_color = None;
    v.window_fill = POPUP_BG;
    v.panel_fill = Color32::from_rgb(0x2b, 0x2a, 0x33);
    v.window_stroke = Stroke::new(1.0, POPUP_BORDER);
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow = Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(110) };
    v.popup_shadow = Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(100) };
    v.extreme_bg_color = FIELD_BG;
    v.text_edit_bg_color = Some(FIELD_BG);
    v.faint_bg_color = Color32::from_rgb(0x35, 0x34, 0x3e);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = Color32::from_rgb(0x00, 0x5e, 0x6e);
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.text_cursor.stroke = Stroke::new(1.5, TEXT);
    v.warn_fg_color = Color32::from_rgb(0xff, 0xbd, 0x4f);
    v.error_fg_color = Color32::from_rgb(0xff, 0x84, 0x8b);
    v.disabled_alpha = 0.4;

    let w = &mut v.widgets;
    let radius = CornerRadius::same(4);
    // Labels, separators, frames.
    w.noninteractive.bg_fill = POPUP_BG;
    w.noninteractive.weak_bg_fill = POPUP_BG;
    w.noninteractive.bg_stroke = Stroke::new(1.0, POPUP_BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.corner_radius = radius;
    // Buttons at rest: a translucent fill (menu items have none until hovered).
    let translucent = |a: u8| Color32::from_rgba_unmultiplied(0xcf, 0xcf, 0xd8, a);
    for (state, fill, bg) in [
        (&mut w.inactive, translucent(31), FIELD_BG), // bg_fill: checkbox and radio boxes
        (&mut w.hovered, ITEM_HOVER, ITEM_HOVER),
        (&mut w.active, ITEM_ACTIVE, ITEM_ACTIVE),
        (&mut w.open, ITEM_HOVER, ITEM_HOVER),
    ] {
        state.weak_bg_fill = fill;
        state.bg_fill = bg;
        state.bg_stroke = Stroke::NONE;
        state.fg_stroke = Stroke::new(1.0, TEXT);
        state.corner_radius = radius;
        state.expansion = 0.0; // no growing on hover, as in Firefox
    }
    w.inactive.bg_stroke = Stroke::NONE;
    // Keyboard focus and text fields being edited get the accent ring.
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);

    let sp = &mut s.spacing;
    sp.item_spacing = vec2(6.0, 4.0);
    sp.button_padding = vec2(10.0, 5.0);
    sp.menu_margin = Margin::same(4);
    sp.window_margin = Margin::same(12);
    sp.interact_size = vec2(32.0, 26.0);
    sp.menu_width = 240.0;
    sp.menu_spacing = 4.0;
    sp.icon_width = 16.0;
    sp.icon_width_inner = 10.0;
    sp.scroll = egui::style::ScrollStyle::thin();
    s.interaction.tooltip_delay = 0.4;
}

/// Menus and context menus: egui's flat menu items, with Firefox's roomier rows.
/// Pass to `Popup::style`; submenus inherit it.
pub fn menu(s: &mut egui::Style) {
    egui::containers::menu::menu_style(s);
    s.spacing.button_padding = vec2(8.0, 5.0);
    s.spacing.item_spacing.y = 1.0;
}

#[cfg(test)]
mod tests {
    #[test]
    fn applies_to_dark_whatever_the_system_theme() {
        let ctx = eframe::egui::Context::default();
        super::apply(&ctx);
        let style = ctx.style_of(eframe::egui::Theme::Dark);
        assert_eq!(style.visuals.window_fill, super::POPUP_BG);
        assert_eq!(ctx.theme(), eframe::egui::Theme::Dark);
    }
}
