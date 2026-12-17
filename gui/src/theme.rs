use rune::{Color, Shadow, TextStyle};
use rune_kit::{Kit, PaletteFocus, PaletteSeed};

#[derive(Clone)]
pub struct Ui {
    pub k: Kit,
    pub dark: bool,
    pub page: Color,
    pub canvas: Color,
    pub surface: Color,
    pub surface_2: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    pub accent: Color,
    pub accent_ink: Color,
    pub accent_soft: Color,
    pub border: Color,
    pub border_strong: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    pub page_shadow: Color,
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::srgb_u8(r, g, b)
}

pub fn ui(dark: bool) -> Ui {
    if dark {
        let page = rgb(18, 23, 27);
        let canvas = rgb(13, 17, 20);
        let surface = rgb(26, 32, 37);
        let surface_2 = rgb(33, 40, 46);
        let text = rgb(234, 230, 222);
        let muted = rgb(157, 165, 173);
        let faint = rgb(112, 120, 128);
        let accent = rgb(112, 194, 214);
        let accent_ink = rgb(12, 28, 34);
        let accent_soft = rgb(31, 62, 72);
        let border = rgb(48, 57, 64);
        let border_strong = rgb(66, 77, 86);
        let seed = PaletteSeed {
            bg: surface,
            fg: text,
            accent,
        };
        let mut k = Kit::from_palette_focus(seed, PaletteFocus::Accent);
        k.c.page = page;
        k.c.bg_base = page;
        k.c.bg_deep = canvas;
        k.c.surface_base = surface;
        k.c.surface_weak = surface;
        k.c.surface_raised = surface_2;
        k.c.surface_raised_base = surface_2;
        k.c.layer_01 = surface;
        k.c.layer_02 = surface_2;
        k.c.border_weak = border;
        k.c.border_muted = border;
        k.c.border_base = border_strong;
        Ui {
            k,
            dark,
            page,
            canvas,
            surface,
            surface_2,
            text,
            muted,
            faint,
            accent,
            accent_ink,
            accent_soft,
            border,
            border_strong,
            success: rgb(118, 202, 154),
            warning: rgb(232, 180, 98),
            danger: rgb(240, 128, 120),
            page_shadow: Color::BLACK.alpha(0.42),
        }
    } else {
        let page = rgb(246, 243, 236);
        let canvas = rgb(235, 231, 222);
        let surface = rgb(255, 254, 251);
        let surface_2 = rgb(249, 247, 241);
        let text = rgb(31, 41, 50);
        let muted = rgb(96, 106, 116);
        let faint = rgb(131, 140, 148);
        let accent = rgb(27, 92, 112);
        let accent_ink = rgb(255, 255, 255);
        let accent_soft = rgb(223, 236, 239);
        let border = rgb(222, 216, 204);
        let border_strong = rgb(198, 191, 176);
        let seed = PaletteSeed {
            bg: surface,
            fg: text,
            accent,
        };
        let mut k = Kit::from_palette_focus(seed, PaletteFocus::Accent);
        k.c.page = page;
        k.c.bg_base = page;
        k.c.bg_deep = canvas;
        k.c.surface_base = surface;
        k.c.surface_weak = surface;
        k.c.surface_raised = surface;
        k.c.surface_raised_base = surface;
        k.c.layer_01 = surface;
        k.c.layer_02 = surface_2;
        k.c.layer_03 = rgb(242, 238, 230);
        k.c.border_weak = border;
        k.c.border_muted = border;
        k.c.border_base = border_strong;
        Ui {
            k,
            dark,
            page,
            canvas,
            surface,
            surface_2,
            text,
            muted,
            faint,
            accent,
            accent_ink,
            accent_soft,
            border,
            border_strong,
            success: rgb(38, 124, 88),
            warning: rgb(166, 100, 10),
            danger: rgb(182, 43, 33),
            page_shadow: Color::BLACK.alpha(0.18),
        }
    }
}

impl Ui {
    pub fn headline(&self) -> TextStyle {
        TextStyle::new(34.0, 600.0).lh(44.0)
    }
    pub fn title(&self) -> TextStyle {
        TextStyle::new(20.0, 600.0).lh(28.0)
    }
    pub fn section(&self) -> TextStyle {
        TextStyle::new(14.0, 600.0).lh(20.0)
    }
    pub fn body(&self) -> TextStyle {
        TextStyle::new(14.0, 400.0).lh(22.0)
    }
    pub fn body_medium(&self) -> TextStyle {
        TextStyle::new(14.0, 500.0).lh(22.0)
    }
    pub fn small(&self) -> TextStyle {
        TextStyle::new(12.5, 400.0).lh(18.0)
    }
    pub fn small_medium(&self) -> TextStyle {
        TextStyle::new(12.5, 500.0).lh(18.0)
    }
    pub fn tiny(&self) -> TextStyle {
        TextStyle::new(11.5, 400.0).lh(16.0)
    }
    pub fn mono(&self) -> TextStyle {
        TextStyle::new(11.5, 400.0).lh(17.0).mono()
    }
    pub fn card_shadow(&self) -> Vec<Shadow> {
        vec![
            Shadow {
                x: 0.0,
                y: 1.0,
                blur: 2.0,
                spread: 0.0,
                color: self.page_shadow.alpha(0.08),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 10.0,
                blur: 28.0,
                spread: -8.0,
                color: self.page_shadow.alpha(if self.dark { 0.28 } else { 0.22 }),
                inset: false,
            },
        ]
    }
    pub fn page_shadow_layers(&self) -> Vec<Shadow> {
        vec![
            Shadow {
                x: 0.0,
                y: 2.0,
                blur: 6.0,
                spread: 0.0,
                color: self.page_shadow.alpha(0.12),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 18.0,
                blur: 44.0,
                spread: -10.0,
                color: self.page_shadow.alpha(if self.dark { 0.45 } else { 0.28 }),
                inset: false,
            },
        ]
    }
}
