//! Couleurs et réglages visuels, en clair et en sombre.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Ui, vec2,
};

pub struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub line: Color32,
    /// Contour des cases à cocher.
    pub edge: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub select: Color32,
    pub hover: Color32,
    pub field: Color32,
    pub green: Color32,
    pub red: Color32,
    pub amber: Color32,
    pub add_bg: Color32,
    pub del_bg: Color32,
    pub hunk_bg: Color32,
    /// Partie réellement changée d'une ligne.
    pub add_emph: Color32,
    pub del_emph: Color32,
    pub search: Color32,
}

pub const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const DARK: Palette = Palette {
    bg: rgb(0x15191c),
    panel: rgb(0x1c2125),
    line: rgb(0x2e353a),
    edge: rgb(0x5d686e),
    text: rgb(0xdfe4e6),
    dim: rgb(0x98a3a9),
    accent: rgb(0xf0a04b),
    on_accent: rgb(0x23160a),
    select: rgb(0x2b3135),
    hover: rgb(0x262c30),
    field: rgb(0x121518),
    green: rgb(0x6cc58b),
    red: rgb(0xec7f78),
    amber: rgb(0xe3b65c),
    add_bg: rgb(0x1a3226),
    del_bg: rgb(0x3d2224),
    hunk_bg: rgb(0x20282d),
    add_emph: rgb(0x2a5a3d),
    del_emph: rgb(0x6b3034),
    search: rgb(0x6b5418),
};

pub const LIGHT: Palette = Palette {
    bg: rgb(0xffffff),
    panel: rgb(0xf3f5f5),
    line: rgb(0xd6dcde),
    edge: rgb(0x8a979d),
    text: rgb(0x1d2529),
    dim: rgb(0x56636a),
    accent: rgb(0xa9560b),
    on_accent: rgb(0xffffff),
    select: rgb(0xdfe5e6),
    hover: rgb(0xe9eded),
    field: rgb(0xffffff),
    green: rgb(0x1d7a41),
    red: rgb(0xb93831),
    amber: rgb(0x7d5800),
    add_bg: rgb(0xdff3e5),
    del_bg: rgb(0xfbe3e1),
    hunk_bg: rgb(0xeaf0f2),
    add_emph: rgb(0xa6e0b8),
    del_emph: rgb(0xf4b9b3),
    search: rgb(0xffe08a),
};

pub fn palette(ui: &Ui) -> &'static Palette {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

/// IBM Plex d'abord ; les polices d'egui et du système comblent les manques.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let faces: [(&str, FontFamily, &'static [u8]); 4] = [
        ("plex", FontFamily::Proportional, include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf")),
        ("plex-medium", FontFamily::Name("medium".into()), include_bytes!("../../assets/fonts/IBMPlexSans-Medium.ttf")),
        ("plex-semibold", FontFamily::Name("semibold".into()), include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf")),
        ("plex-mono", FontFamily::Monospace, include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf")),
    ];
    for (name, family, bytes) in faces {
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
        fonts.families.entry(family).or_insert_with(|| fallback.clone()).insert(0, name.to_owned());
    }
    fonts
}

pub fn apply_theme(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    for (theme, p) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |s| {
            s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
            s.text_styles.insert(TextStyle::Button, medium(14.0));
            s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
            s.text_styles.insert(TextStyle::Heading, semibold(18.0));
            s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.5));
            s.spacing.button_padding = vec2(12.0, 6.0);
            s.spacing.item_spacing = vec2(8.0, 6.0);
            let v = &mut s.visuals;
            v.panel_fill = p.bg;
            v.window_fill = p.panel;
            v.window_stroke = Stroke::new(1.0, p.line);
            v.extreme_bg_color = p.field;
            v.text_edit_bg_color = Some(p.field);
            v.selection.bg_fill = p.accent.gamma_multiply(0.45);
            v.selection.stroke = Stroke::new(1.0, p.accent);
            v.hyperlink_color = p.accent;
            let w = &mut v.widgets;
            w.noninteractive.fg_stroke.color = p.text;
            w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
            for (state, fill) in [(&mut w.inactive, p.panel), (&mut w.hovered, p.hover), (&mut w.active, p.select), (&mut w.open, p.select)] {
                state.bg_fill = fill;
                state.weak_bg_fill = fill;
                state.bg_stroke = Stroke::new(1.0, p.line);
                state.fg_stroke.color = p.text;
                state.corner_radius = CornerRadius::same(6);
                state.expansion = 0.0;
            }
        });
    }
}

