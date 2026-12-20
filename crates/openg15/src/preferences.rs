use std::path::{Path, PathBuf};

pub const LANGUAGES: [&str; 6] = ["auto", "en", "tr", "de", "es", "pl"];
pub const THEMES: [&str; 3] = ["system", "light", "dark"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub language: usize,
    pub theme: usize,
    pub keep_in_tray: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: 0,
            theme: 0,
            keep_in_tray: true,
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
                    _ => {}
                }
            }
        }
        prefs
    }

    pub fn load(path: &Path) -> Self {
        Self::parse(&std::fs::read_to_string(path).unwrap_or_default())
    }

    pub fn save(self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(
            &tmp,
            format!(
                "lang={}\ntheme={}\ntray={}\n",
                LANGUAGES[self.language], THEMES[self.theme], self.keep_in_tray
            ),
        )?;
        std::fs::rename(tmp, path)
    }

    pub fn language_code(self) -> &'static str {
        if self.language == 0 {
            let env = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
                .map(|name| std::env::var(name).unwrap_or_default());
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

fn detect_language<'a>(values: impl IntoIterator<Item = &'a str>) -> &'static str {
    for value in values {
        for locale in value.split(':') {
            let base = locale
                .trim()
                .split(['_', '-', '.', '@'])
                .next()
                .unwrap_or("");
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
    // Polish groups digits with a (non-breaking) space, the others used here with a dot.
    let separator = match lang {
        "en" => ',',
        "pl" => '\u{a0}',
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
        assert_eq!(detect_language(["fr:tr_TR.UTF-8:de", "pl"]), "tr");
        assert_eq!(detect_language(["fr", "de-DE", "es"]), "de");
        assert_eq!(detect_language(["", "C", "es_ES@euro", "pl"]), "es");
        assert_eq!(detect_language(["", "", "", "pl_PL.UTF-8"]), "pl");
        assert_eq!(detect_language(["C.UTF-8", "fr"]), "en");
        assert_eq!(detect_language(["EN_US"]), "en");
    }

    #[test]
    fn config_round_trip_and_garbage() {
        let dir = std::env::temp_dir().join(format!("openg15-config-test-{}", std::process::id()));
        let path = dir.join("ui.conf");
        assert_eq!(Preferences::load(&path), Preferences::default());
        let prefs = Preferences::parse("junk\nlang=tr\ntheme=dark\ntray=false\nunknown=x\n");
        assert_eq!(
            prefs,
            Preferences {
                language: 2,
                theme: 2,
                keep_in_tray: false,
            }
        );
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
        assert_eq!(format_rpm(0, "en"), "0");
        assert_eq!(format_rpm(999, "en"), "999");
    }
}
