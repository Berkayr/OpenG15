//! Runs the real binary against stand-ins for the desktop tools that accept only the exact
//! documented arguments.
#![cfg(target_os = "linux")]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TOOL: &str = r#"#!/bin/sh
cd "${0%/*}/../state" || exit 1
if [ "$*" = "$(cat read)" ]; then
    exec cat "$(cat rate)"
fi
for rate in 60 165; do
    if [ "$*" = "$(cat "set-$rate")" ]; then
        echo "$rate" >rate
        exit
    fi
done
echo "unexpected arguments: $*" >&2
exit 1
"#;

struct Session {
    root: PathBuf,
    desktop: &'static str,
}

impl Session {
    /// `at` gives the tool's reply at a refresh rate, `set` the arguments that select it.
    fn new(
        desktop: &'static str,
        tool: &str,
        read: &str,
        at: impl Fn(u32) -> String,
        set: impl Fn(u32) -> String,
    ) -> Self {
        let root = std::env::temp_dir().join(format!("openg15-{desktop}-{}", std::process::id()));
        for dir in ["bin", "state", "config/openg15"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let write =
            |name: &str, text: &str| fs::write(root.join("state").join(name), text).unwrap();
        write("read", read);
        write("rate", "165");
        for rate in [60, 165] {
            write(&rate.to_string(), &at(rate));
            write(&format!("set-{rate}"), &set(rate));
        }
        let tool = root.join("bin").join(tool);
        fs::write(&tool, TOOL).unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        Self { root, desktop }
    }

    fn run(&self, action: &str) -> Output {
        let path = std::env::join_paths([
            &self.root.join("bin"),
            Path::new("/usr/bin"),
            Path::new("/bin"),
        ]);
        Command::new(env!("CARGO_BIN_EXE_openg15"))
            .arg(action)
            .env_clear()
            .env("PATH", path.unwrap())
            .env("XDG_CURRENT_DESKTOP", self.desktop)
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .output()
            .unwrap()
    }

    fn rate(&self) -> String {
        fs::read_to_string(self.root.join("state/rate"))
            .unwrap()
            .trim()
            .into()
    }

    fn preferences(&self) -> String {
        fs::read_to_string(self.root.join("config/openg15/ui.conf")).unwrap()
    }

    fn lowers_and_restores(&self) {
        let modes = String::from_utf8(self.run("--display-modes").stdout).unwrap();
        assert!(modes.contains("Internal panel: eDP-1"), "{modes}");
        assert!(modes.contains("Available rates (Hz): [60, 165]"), "{modes}");

        let lowered = self.run("--test-lower-refresh");
        assert!(lowered.status.success(), "{}: {lowered:?}", self.desktop);
        assert_eq!(self.rate(), "60");
        assert!(
            self.preferences()
                .contains(&format!("{} 1920 1080 ", self.desktop.to_lowercase()))
        );

        let restored = self.run("--restore-display");
        assert!(restored.status.success(), "{}: {restored:?}", self.desktop);
        assert_eq!(self.rate(), "165");

        // A rate chosen by the user is not replaced.
        assert!(self.run("--test-lower-refresh").status.success());
        let owned = self.preferences();
        fs::write(self.root.join("state/rate"), "165").unwrap();
        self.run("--restore-display");
        assert_eq!(self.rate(), "165");
        assert_ne!(self.preferences(), owned);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn kde() {
    let at = |rate| {
        let (high, low) = if rate == 165 { ("*!", "") } else { ("!", "*") };
        format!(
            "Output: 1 eDP-1 enabled connected priority 1 Panel \
             Modes:  1:1920x1080@165.00{high}  2:1920x1080@60.00{low}  3:1280x720@60.00 \
             Geometry: 0,0 1920x1080 Scale: 1 Rotation: 1"
        )
    };
    let set = |rate| format!("output.eDP-1.mode.{}", if rate == 165 { 1 } else { 2 });
    Session::new("KDE", "kscreen-doctor", "-o", at, set).lowers_and_restores();
}

#[test]
fn gnome() {
    let sample = include_str!("samples/mutter.json");
    let current = r#""is-current": {"type": "b", "data": true}"#;
    let at = |rate| {
        if rate == 165 {
            return sample.into();
        }
        let sixty =
            r#""1920x1080@60.001", 1920, 1080, 60.000999450683594, 1.0, [1.0, 1.25, 1.5, 2.0], {"#;
        sample.replacen(&format!("{current}, "), "", 1).replacen(
            sixty,
            &format!("{sixty}{current}"),
            1,
        )
    };
    let call = "--user --json=short --timeout=5 -- call org.gnome.Mutter.DisplayConfig \
                /org/gnome/Mutter/DisplayConfig org.gnome.Mutter.DisplayConfig";
    let set = |rate| {
        format!(
            "{call} ApplyMonitorsConfig uua(iiduba(ssa{{sv}}))a{{sv}} 7 1 2 \
             1920 0 1.3333333730697632 1 true 1 eDP-1 1920x1080@{} 2 color-mode u 1 rgb-range u 1 \
             0 0 1.0 0 false 1 HDMI-1 1920x1080@120.000 \
             3 underscanning b false color-mode u 0 rgb-range u 2 \
             2 layout-mode u 1 monitors-for-lease a(ssss) 1 DP-3 VRV Headset 7",
            if rate == 165 { "165.004" } else { "60.001" }
        )
    };
    Session::new(
        "GNOME",
        "busctl",
        &format!("{call} GetCurrentState"),
        at,
        set,
    )
    .lowers_and_restores();
}

#[test]
fn sway() {
    let at = |rate| {
        let sample = include_str!("samples/sway.json");
        let (modes, current) = sample.split_once("\"current_mode\"").unwrap();
        let current = current.replacen("165004", if rate == 165 { "165004" } else { "60001" }, 1);
        format!("{modes}\"current_mode\"{current}")
    };
    let set = |rate| {
        let rate = if rate == 165 { "165.004" } else { "60.001" };
        format!("-- output eDP-1 mode 1920x1080@{rate}Hz")
    };
    Session::new("sway", "swaymsg", "-r -t get_outputs", at, set).lowers_and_restores();
}

#[test]
fn hyprland() {
    let at = |rate| {
        let sample = include_str!("samples/wlr-randr.json");
        if rate == 165 {
            return sample.into();
        }
        let (external, internal) = sample.split_once("\"name\": \"eDP-1\"").unwrap();
        let internal = internal
            .replacen("\"current\": false", "\"current\": now", 1)
            .replacen("\"current\": true", "\"current\": false", 1)
            .replacen("\"current\": now", "\"current\": true", 1);
        format!("{external}\"name\": \"eDP-1\"{internal}")
    };
    let set = |rate| {
        let rate = if rate == 165 { "165.004" } else { "60.001" };
        format!("--output eDP-1 --mode 1920x1080@{rate}Hz")
    };
    Session::new("Hyprland", "wlr-randr", "--json", at, set).lowers_and_restores();
}
