use clap::ValueEnum;
use ratatui::style::Color;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::ui) struct Appearance {
    pub theme: Theme,
    pub show_cost: bool,
}

impl Appearance {
    pub fn from_config(config: &serde_json::Value) -> Self {
        Self {
            theme: config["theme"]
                .as_str()
                .and_then(|s| Theme::from_str(s, true).ok())
                .unwrap_or_default(),
            show_cost: config["show_cost"].as_bool().unwrap_or_default(),
        }
    }
}

#[derive(
    Clone, Copy, Default, ValueEnum, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Phosphor,
    Light,
    Dark,
    #[default]
    Midnight,
    Dracula,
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
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Midnight => "midnight",
            Self::Dracula => "dracula",
            Self::Slate => "slate",
            Self::Grove => "grove",
            Self::Paper => "paper",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::Phosphor => "Ink black and phosphor green",
            Self::Light => "Zinc light",
            Self::Dark => "Zinc dark",
            Self::Midnight => "Midnight violet",
            Self::Dracula => "Dracula purple and pink",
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
            Self::Light => Palette {
                base: rgb(0xffffff),
                panel: rgb(0xf5f5f5),
                edge: rgb(0xd4d4d4),
                text: rgb(0x0a0a0a),
                muted: rgb(0x737373),
                accent: rgb(0x262626),
                code: rgb(0x1d4ed8),
                good: rgb(0x15803d),
                warn: rgb(0xa16207),
                error: rgb(0xb91c1c),
            },
            Self::Dark => Palette {
                base: rgb(0x0a0a0a),
                panel: rgb(0x171717),
                edge: rgb(0x404040),
                text: rgb(0xfafafa),
                muted: rgb(0xa1a1a1),
                accent: rgb(0xe5e5e5),
                code: rgb(0x93c5fd),
                good: rgb(0x86efac),
                warn: rgb(0xfcd34d),
                error: rgb(0xf87171),
            },
            Self::Midnight => Palette {
                base: rgb(0x0c0915),
                panel: rgb(0x171323),
                edge: rgb(0x403653),
                text: rgb(0xfafafa),
                muted: rgb(0xb6afcb),
                accent: rgb(0xaa8aff),
                code: rgb(0xd4c5ff),
                good: rgb(0x74e5b1),
                warn: rgb(0xffd080),
                error: rgb(0xff929e),
            },
            Self::Dracula => Palette {
                base: rgb(0x282a36),
                panel: rgb(0x343746),
                edge: rgb(0x525570),
                text: rgb(0xf8f8f2),
                muted: rgb(0xa3abd0),
                accent: rgb(0xbd93f9),
                code: rgb(0x8be9fd),
                good: rgb(0x50fa7b),
                warn: rgb(0xf1fa8c),
                error: rgb(0xff5555),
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
