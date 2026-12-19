use clap::ValueEnum;
use ratatui::style::Color;

#[derive(Clone, Copy, Default, ValueEnum, Debug, PartialEq)]
pub enum Theme {
    #[default]
    Phosphor,
    Slate,
    Grove,
    Paper,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Palette {
    pub base: Color,
    pub panel: Color,
    pub edge: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub code: Color,
    pub good: Color,
    pub warn: Color,
    pub error: Color,
}
impl Theme {
    pub fn name(self) -> &'static str {
        match self {
            Self::Phosphor => "phosphor",
            Self::Slate => "slate",
            Self::Grove => "grove",
            Self::Paper => "paper",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::Phosphor => "Ink black and phosphor green",
            Self::Slate => "Charcoal and sky blue",
            Self::Grove => "Deep green and mint",
            Self::Paper => "Warm light with blue ink",
        }
    }
    pub fn palette(self) -> Palette {
        let rgb = Color::from_u32;
        match self {
            Self::Phosphor => Palette {
                base: rgb(0x020803),
                panel: rgb(0x04120a),
                edge: rgb(0x1d6b33),
                text: rgb(0x5cff8a),
                muted: rgb(0x2fc45a),
                accent: rgb(0x39ff6a),
                code: rgb(0x7dffd4),
                good: rgb(0xa8ffc4),
                warn: rgb(0xffb000),
                error: rgb(0xff6a4d),
            },
            Self::Slate => Palette {
                base: rgb(0x14161a),
                panel: rgb(0x1f2430),
                edge: rgb(0x424c5e),
                text: rgb(0xe2e8f0),
                muted: rgb(0x94a3b8),
                accent: rgb(0x38bdf8),
                code: rgb(0x93d6fa),
                good: rgb(0x5ee0ad),
                warn: rgb(0xfacc65),
                error: rgb(0xfb818b),
            },
            Self::Grove => Palette {
                base: rgb(0x101c1a),
                panel: rgb(0x1b302b),
                edge: rgb(0x425e56),
                text: rgb(0xe1eee6),
                muted: rgb(0x9bbab1),
                accent: rgb(0x69e1bc),
                code: rgb(0xc3df95),
                good: rgb(0x94e18b),
                warn: rgb(0xf8c471),
                error: rgb(0xff9387),
            },
            Self::Paper => Palette {
                base: rgb(0xfaf8f2),
                panel: rgb(0xe6ebf2),
                edge: rgb(0xa0aabd),
                text: rgb(0x242a39),
                muted: rgb(0x596579),
                accent: rgb(0x115aae),
                code: rgb(0x6049a1),
                good: rgb(0x087249),
                warn: rgb(0x9a5400),
                error: rgb(0xb02c45),
            },
        }
    }
}
