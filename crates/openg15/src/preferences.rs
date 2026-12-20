use std::path::{Path, PathBuf};

pub const LANGUAGES: [&str; 16] = [
    "auto", "en", "tr", "de", "es", "pl", "fr", "it", "pt_BR", "ru", "uk", "ja", "zh_CN", "ko",
    "nl", "cs",
];
pub const THEMES: [&str; 3] = ["system", "light", "dark"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub language: usize,
    pub theme: usize,
    pub keep_in_tray: bool,
    pub lower_refresh: bool,
    #[cfg(any(windows, test))]
    pub refresh_change: Option<crate::display::Change>,
    #[cfg(any(windows, test))]
    pub refresh_paused: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: 0,
            theme: 0,
            keep_in_tray: true,
            lower_refresh: false,
            #[cfg(any(windows, test))]
            refresh_change: None,
            #[cfg(any(windows, test))]
            refresh_paused: false,
        }
    }
}

impl Preferences {
    pub fn parse(text: &str) -> Self {
        let mut prefs = Self::default();
        for line in text.lines() {
            if let Some((key, value)) = line.split_once('=') {
                match key.trim() {
                    "lang" => prefs.language = index(&LANGUAGES, value.trim()).unwrap_or(0),
                    "theme" => prefs.theme = index(&THEMES, value.trim()).unwrap_or(0),
                    "tray" => prefs.keep_in_tray = value.trim() != "false",
                    "lower-refresh" => prefs.lower_refresh = value.trim() == "true",
                    #[cfg(any(windows, test))]
                    "refresh-paused" => prefs.refresh_paused = value.trim() == "true",
                    #[cfg(any(windows, test))]
                    "refresh-change" => {
                        prefs.refresh_change = crate::display::Change::parse(value.trim())
                    }
                    _ => {}
                }
            }
        }
        prefs
    }

    pub fn load(path: &Path) -> Self {
        Self::parse(&std::fs::read_to_string(path).unwrap_or_default())
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let text = format!(
            "lang={}\ntheme={}\ntray={}\nlower-refresh={}\n",
            LANGUAGES[self.language], THEMES[self.theme], self.keep_in_tray, self.lower_refresh
        );
        #[cfg(any(windows, test))]
        let text = format!("{text}refresh-paused={}\n", self.refresh_paused);
        #[cfg(any(windows, test))]
        let text = if let Some(change) = &self.refresh_change {
            format!("{text}refresh-change={}\n", change.encode())
        } else {
            text
        };
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, path)
    }

    pub fn language_code(&self) -> &'static str {
        if self.language == 0 {
            let env = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
                .map(|name| std::env::var(name).unwrap_or_default());
            #[cfg(windows)]
            let env = {
                let [language, all, messages, lang] = env;
                [language, all, messages, lang, windows_locale()]
            };
            detect_language(env.iter().map(String::as_str))
        } else {
            LANGUAGES[self.language]
        }
    }
}

pub fn index(values: &[&str], value: &str) -> Option<usize> {
    values.iter().position(|v| *v == value)
}

#[cfg(not(windows))]
pub fn config_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .map(|p| p.join("openg15/ui.conf"))
}

#[cfg(windows)]
pub fn config_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("OpenG15/ui.conf"))
}

#[cfg(windows)]
fn windows_locale() -> String {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    let mut name = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
    // SAFETY: name is a writable UTF-16 buffer of the supplied length.
    let len = unsafe { GetUserDefaultLocaleName(name.as_mut_ptr(), name.len() as i32) };
    if len > 0 {
        String::from_utf16_lossy(&name[..len as usize - 1])
    } else {
        String::new()
    }
}

fn detect_language<'a>(values: impl IntoIterator<Item = &'a str>) -> &'static str {
    for value in values {
        for locale in value.split(':') {
            let base = locale
                .trim()
                .split(['_', '-', '.', '@'])
                .next()
                .unwrap_or("");
            if base.eq_ignore_ascii_case("pt") {
                return "pt_BR";
            }
            if base.eq_ignore_ascii_case("zh") {
                return "zh_CN";
            }
            if let Some(code) = LANGUAGES[1..]
                .iter()
                .find(|code| base.eq_ignore_ascii_case(code))
            {
                return code;
            }
        }
    }
    "en"
}

pub fn format_rpm(rpm: i32, lang: &str) -> String {
    let digits = rpm.max(0).to_string();
    let separator = match lang {
        "en" | "ja" | "zh_CN" | "ko" => ',',
        "pl" | "ru" | "uk" | "cs" => '\u{a0}',
        "fr" => '\u{202f}',
        _ => '.',
    };
    let mut result = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(separator);
        }
        result.push(c);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_order_and_fallback() {
        assert_eq!(detect_language(["xx:tr_TR.UTF-8:de", "pl"]), "tr");
        assert_eq!(detect_language(["xx", "de-DE", "es"]), "de");
        assert_eq!(detect_language(["", "C", "es_ES@euro", "pl"]), "es");
        assert_eq!(detect_language(["", "", "", "pl_PL.UTF-8"]), "pl");
        assert_eq!(detect_language(["C.UTF-8", "xx"]), "en");
        assert_eq!(detect_language(["EN_US"]), "en");
        for (locale, expected) in [
            ("fr_FR", "fr"),
            ("it-IT", "it"),
            ("pt-BR", "pt_BR"),
            ("pt_BR.UTF-8", "pt_BR"),
            ("ru_RU", "ru"),
            ("uk_UA", "uk"),
            ("ja_JP", "ja"),
            ("zh_CN", "zh_CN"),
            ("zh-CN", "zh_CN"),
            ("zh_Hans", "zh_CN"),
            ("ko_KR", "ko"),
            ("nl_NL", "nl"),
            ("cs_CZ", "cs"),
        ] {
            assert_eq!(detect_language([locale]), expected);
        }
    }

    #[test]
    fn config_round_trip_and_garbage() {
        let dir = std::env::temp_dir().join(format!("openg15-config-test-{}", std::process::id()));
        let path = dir.join("ui.conf");
        assert_eq!(Preferences::load(&path), Preferences::default());
        let prefs = Preferences::parse(
            "junk\nlang=tr\ntheme=dark\ntray=false\nlower-refresh=true\nunknown=x\n",
        );
        assert_eq!(
            prefs,
            Preferences {
                language: 2,
                theme: 2,
                keep_in_tray: false,
                lower_refresh: true,
                ..Preferences::default()
            }
        );
        let prefs = Preferences {
            refresh_change: crate::display::Change::parse("1920 1080 32 0 0 60 165 panel"),
            ..prefs
        };
        assert!(prefs.refresh_change.is_some());
        prefs.save(&path).unwrap();
        assert_eq!(Preferences::load(&path), prefs);
        assert_eq!(
            Preferences::parse("lang=xx\ntheme=bad\n"),
            Preferences::default()
        );
        assert_eq!(Preferences::parse("garbage"), Preferences::default());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rpm_grouping() {
        assert_eq!(format_rpm(2140, "en"), "2,140");
        for lang in ["tr", "de", "es"] {
            assert_eq!(format_rpm(2140, lang), "2.140");
        }
        assert_eq!(format_rpm(2140, "pl"), "2\u{a0}140");
        assert_eq!(format_rpm(2140, "ru"), "2\u{a0}140");
        assert_eq!(format_rpm(2140, "fr"), "2\u{202f}140");
        assert_eq!(format_rpm(2140, "ja"), "2,140");
        assert_eq!(format_rpm(0, "en"), "0");
        assert_eq!(format_rpm(999, "en"), "999");
    }
}
