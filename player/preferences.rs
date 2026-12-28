use crate::audio_fx::{self, Preset};
use std::fs;
pub const PROFILES: [Preset; 5] = [
    Preset::Off,
    Preset::Speech,
    Preset::Bass,
    Preset::Night,
    Preset::Custom,
];
const KEYS: [&str; 5] = ["off", "speech", "bass", "night", "custom"];
pub fn name(p: Preset, en: bool) -> &'static str {
    match (p, en) {
        (Preset::Off, true) => "Off",
        (Preset::Off, false) => "Без обработки",
        (Preset::Speech, true) => "Speech",
        (Preset::Speech, false) => "Речь",
        (Preset::Bass, true) => "Bass",
        (Preset::Bass, false) => "Бас",
        (Preset::Night, true) => "Night",
        (Preset::Night, false) => "Ночь",
        (Preset::Custom, true) => "Custom",
        (Preset::Custom, false) => "Свои настройки",
    }
}
pub struct Audio {
    manual: [i8; 8],
}
impl Audio {
    fn parse(s: &str) -> (Preset, [i8; 8]) {
        let mut preset = Preset::Off;
        let mut bands = [0i8; 8];
        for line in s.lines() {
            if let Some(v) = line.strip_prefix("profile=") {
                preset = KEYS
                    .iter()
                    .position(|&k| k == v)
                    .map_or(Preset::Off, |i| PROFILES[i]);
            } else if let Some(v) = line.strip_prefix("bands=") {
                let values: Result<Vec<i8>, _> =
                    v.split_whitespace().take(9).map(str::parse).collect();
                if let Ok(values) = values {
                    if let Ok(v) = <[i8; 8]>::try_from(values) {
                        bands = v.map(|n| n.clamp(-9, 9));
                    }
                }
            }
        }
        (preset, bands)
    }
    pub fn load() -> Self {
        let raw = if cfg!(test) {
            String::new()
        } else {
            fs::read_to_string(crate::theme::profile().join("player-v9.ini")).unwrap_or_default()
        };
        let (p, manual) = Self::parse(&raw);
        if manual != [0; 8] {
            audio_fx::set_bands(manual);
        }
        audio_fx::set_preset(p);
        Self { manual }
    }
    pub fn command(&mut self, id: usize) -> std::io::Result<()> {
        match id {
            500..=504 => audio_fx::set_preset(PROFILES[id - 500]),
            505 => {
                self.manual = [0; 8];
                audio_fx::set_bands(self.manual);
            }
            600..=751 => {
                let zone = id - 600;
                self.manual = audio_fx::bands();
                self.manual[zone / 19] = (zone % 19) as i8 - 9;
                audio_fx::set_bands(self.manual);
            }
            _ => return Ok(()),
        }
        if cfg!(test) {
            return Ok(());
        }
        let profile = KEYS[PROFILES
            .iter()
            .position(|&p| p == audio_fx::preset())
            .unwrap_or_default()];
        let gains = self.manual.map(|v| v.to_string()).join(" ");
        let root = crate::theme::profile();
        fs::create_dir_all(&root)?;
        let temp = root.join(format!("player-v9.{}.tmp", std::process::id()));
        fs::write(&temp, format!("profile={profile}\nbands={gains}\n"))?;
        let result = fs::rename(&temp, root.join("player-v9.ini"));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}
#[test]
fn profile_limits() {
    assert_eq!(
        Audio::parse("profile=night\nbands=-50 1 2 3 4 5 6 22"),
        (Preset::Night, [-9, 1, 2, 3, 4, 5, 6, 9])
    );
    assert_eq!(
        Audio::parse("profile=oops\nbands=9 9"),
        (Preset::Off, [0; 8])
    );
}
