use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Stroke, Visuals};
use std::path::Path;

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub surface: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub border: Color32,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: Color32::from_rgb(20, 24, 28),
            panel: Color32::from_rgb(27, 32, 38),
            surface: Color32::from_rgb(34, 40, 48),
            text: Color32::from_rgb(232, 230, 225),
            muted: Color32::from_rgb(154, 164, 174),
            accent: Color32::from_rgb(111, 194, 214),
            accent_soft: Color32::from_rgb(39, 66, 75),
            success: Color32::from_rgb(100, 190, 144),
            warning: Color32::from_rgb(232, 173, 87),
            danger: Color32::from_rgb(237, 124, 116),
            border: Color32::from_rgb(51, 60, 70),
        }
    } else {
        Palette {
            bg: Color32::from_rgb(247, 245, 239),
            panel: Color32::from_rgb(252, 251, 247),
            surface: Color32::WHITE,
            text: Color32::from_rgb(31, 41, 51),
            muted: Color32::from_rgb(102, 112, 133),
            accent: Color32::from_rgb(31, 95, 115),
            accent_soft: Color32::from_rgb(221, 235, 239),
            success: Color32::from_rgb(47, 125, 90),
            warning: Color32::from_rgb(178, 106, 0),
            danger: Color32::from_rgb(180, 35, 24),
            border: Color32::from_rgb(217, 212, 199),
        }
    }
}

fn add_font(defs: &mut FontDefinitions, family: &str, paths: &[&str]) -> bool {
    for path in paths {
        if let Ok(bytes) = std::fs::read(Path::new(path)) {
            let key = family.to_owned();
            defs.font_data
                .insert(key.clone(), FontData::from_owned(bytes).into());
            defs.families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, key.clone());
            defs.families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, key);
            return true;
        }
    }
    false
}

pub fn install_fonts(ctx: &Context) {
    let mut defs = FontDefinitions::default();
    #[cfg(target_os = "windows")]
    {
        add_font(
            &mut defs,
            "cjk",
            &[
                r"C:\Windows\Fonts\msyh.ttc",
                r"C:\Windows\Fonts\simhei.ttf",
                r"C:\Windows\Fonts\STSONG.TTF",
            ],
        );
        add_font(&mut defs, "latin", &[r"C:\Windows\Fonts\times.ttf"]);
    }
    #[cfg(target_os = "macos")]
    {
        add_font(
            &mut defs,
            "cjk",
            &[
                "/System/Library/Fonts/PingFang.ttc",
                "/System/Library/Fonts/Supplemental/Songti.ttc",
            ],
        );
        add_font(
            &mut defs,
            "latin",
            &["/System/Library/Fonts/Supplemental/Times New Roman.ttf"],
        );
    }
    #[cfg(target_os = "linux")]
    {
        add_font(
            &mut defs,
            "cjk",
            &[
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
                "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            ],
        );
        add_font(
            &mut defs,
            "latin",
            &[
                "/usr/share/fonts/truetype/msttcorefonts/Times_New_Roman.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            ],
        );
    }
    ctx.set_fonts(defs);
}

pub fn apply(ctx: &Context, dark: bool) {
    let p = palette(dark);
    let mut visuals = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.dark_mode = dark;
    visuals.override_text_color = Some(p.text);
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.panel;
    visuals.extreme_bg_color = p.surface;
    visuals.faint_bg_color = p.panel;
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.noninteractive.bg_fill = p.panel;
    visuals.widgets.noninteractive.weak_bg_fill = p.panel;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.muted);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.bg_fill = p.surface;
    visuals.widgets.inactive.weak_bg_fill = p.panel;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.hovered.bg_fill = p.accent_soft;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.active.bg_fill = p.accent;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.fg_stroke =
        Stroke::new(1.0, if dark { Color32::BLACK } else { Color32::WHITE });
    visuals.window_corner_radius = egui::CornerRadius::same(12);
    visuals.menu_corner_radius = egui::CornerRadius::same(10);
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = egui::CornerRadius::same(8);
    }
    ctx.set_visuals(visuals);
    ctx.style_mut_of(
        if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        },
        |style| {
            style.spacing.item_spacing = egui::vec2(10.0, 9.0);
            style.spacing.button_padding = egui::vec2(12.0, 7.0);
            style.spacing.window_margin = egui::Margin::same(16);
            style.spacing.indent = 18.0;
            style
                .text_styles
                .insert(egui::TextStyle::Body, FontId::proportional(14.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, FontId::proportional(14.0));
            style
                .text_styles
                .insert(egui::TextStyle::Heading, FontId::proportional(21.0));
            style
                .text_styles
                .insert(egui::TextStyle::Small, FontId::proportional(12.0));
        },
    );
}

pub fn card_frame(dark: bool) -> egui::Frame {
    let p = palette(dark);
    egui::Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::same(14))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editorial_palette_has_expected_colors() {
        let p = palette(false);
        assert_eq!(p.bg, Color32::from_rgb(247, 245, 239));
        assert_eq!(p.accent, Color32::from_rgb(31, 95, 115));
        assert_ne!(p.text, p.bg);
        assert!(palette(true).text != palette(true).bg);
    }
}
