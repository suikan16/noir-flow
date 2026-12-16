use rusqlite::Connection;
pub struct Settings {
    pub(crate) db: Connection,
}
impl Settings {
    pub fn from_connection(mut db: Connection) -> rusqlite::Result<Self> {
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > 1 {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let tx = db.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL); PRAGMA user_version=1;")?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS plays(session INTEGER PRIMARY KEY, started INTEGER NOT NULL, provider TEXT NOT NULL, track TEXT NOT NULL, title TEXT NOT NULL, artist TEXT NOT NULL, album TEXT NOT NULL, source TEXT NOT NULL, played INTEGER NOT NULL); CREATE INDEX IF NOT EXISTS plays_started ON plays(started DESC)")?;
        tx.commit()?;
        Ok(Self { db })
    }
    pub fn theme(&self) -> String {
        let value = self.get("theme").unwrap_or_else(|| "ruby".into());
        if valid_theme(&value) {
            value
        } else {
            "ruby".into()
        }
    }
    pub fn set_theme(&self, value: &str) -> rusqlite::Result<()> {
        if !valid_theme(value) {
            return Err(rusqlite::Error::InvalidParameterName("theme".into()));
        }
        self.set("theme", value)
    }
    pub fn collapsed(&self) -> bool {
        self.get("sidebar").is_some_and(|s| s == "collapsed")
    }
    pub fn set_collapsed(&self, value: bool) -> rusqlite::Result<()> {
        self.set("sidebar", if value { "collapsed" } else { "expanded" })
    }
    pub fn reduced_motion(&self) -> bool {
        self.get("reduced-motion").is_some_and(|value| value == "1")
    }
    pub fn set_reduced_motion(&self, value: bool) -> rusqlite::Result<()> {
        self.set("reduced-motion", if value { "1" } else { "0" })
    }
    pub fn local_pins(&self) -> rusqlite::Result<Vec<noir_domain::LocalPin>> {
        use rusqlite::OptionalExtension;
        let value: Option<String> = self
            .db
            .query_row(
                "SELECT value FROM settings WHERE key='local-pins'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(value) = value else {
            return Ok(Vec::new());
        };
        if value.len() > 32768 {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let pins: Vec<noir_domain::LocalPin> =
            serde_json::from_str(&value).map_err(|_| rusqlite::Error::InvalidQuery)?;
        if pins.len() > 128
            || pins.iter().any(|pin| {
                noir_domain::Request::SetLocalPin {
                    pin: pin.clone(),
                    pinned: true,
                }
                .validate()
                .is_err()
            })
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        Ok(pins)
    }
    pub fn set_local_pin(&self, pin: &noir_domain::LocalPin, pinned: bool) -> rusqlite::Result<()> {
        noir_domain::Request::SetLocalPin {
            pin: pin.clone(),
            pinned,
        }
        .validate()
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut pins = self.local_pins()?;
        if pinned && !pins.contains(pin) {
            if pins.len() >= 128 {
                return Err(rusqlite::Error::InvalidQuery);
            }
            pins.push(pin.clone());
        } else if !pinned {
            pins.retain(|entry| entry != pin);
        }
        self.set(
            "local-pins",
            &serde_json::to_string(&pins).map_err(|_| rusqlite::Error::InvalidQuery)?,
        )
    }
    pub(crate) fn get(&self, key: &str) -> Option<String> {
        self.db
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .ok()
    }
    pub fn search_history(&self) -> Vec<String> {
        self.get("search_history")
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|query| {
                noir_domain::Request::Search {
                    query: query.clone(),
                    page: 0,
                }
                .validate()
                .is_ok()
            })
            .take(20)
            .collect()
    }
    pub fn record_search(&self, query: &str) -> rusqlite::Result<()> {
        noir_domain::Request::Search {
            query: query.into(),
            page: 0,
        }
        .validate()
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let query = query.trim();
        let mut history = self.search_history();
        history.retain(|row| row != query);
        history.insert(0, query.into());
        history.truncate(20);
        self.set(
            "search_history",
            &serde_json::to_string(&history).map_err(|_| rusqlite::Error::InvalidQuery)?,
        )
    }
    pub fn clear_search_history(&self) -> rusqlite::Result<()> {
        self.set("search_history", "[]")
    }
    pub fn equalizer_presets(&self) -> Vec<noir_domain::EqualizerPreset> {
        self.get("equalizer_presets")
            .and_then(|s| serde_json::from_str::<Vec<noir_domain::EqualizerPreset>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|p| {
                noir_domain::Request::SaveEqualizerPreset {
                    name: p.name.clone(),
                    settings: p.settings.clone(),
                }
                .validate()
                .is_ok()
            })
            .take(32)
            .collect()
    }
    pub fn save_equalizer_preset(
        &self,
        name: &str,
        settings: noir_domain::EqualizerSettings,
    ) -> rusqlite::Result<()> {
        noir_domain::Request::SaveEqualizerPreset {
            name: name.into(),
            settings: settings.clone(),
        }
        .validate()
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut presets = self.equalizer_presets();
        if let Some(preset) = presets.iter_mut().find(|p| p.name == name) {
            preset.settings = settings;
        } else if presets.len() < 32 {
            presets.push(noir_domain::EqualizerPreset {
                name: name.into(),
                settings,
            });
        } else {
            return Err(rusqlite::Error::InvalidQuery);
        }
        self.set(
            "equalizer_presets",
            &serde_json::to_string(&presets).map_err(|_| rusqlite::Error::InvalidQuery)?,
        )
    }
    pub(crate) fn set(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.db.execute("INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[key,value])?;
        Ok(())
    }
}
fn valid_theme(value: &str) -> bool {
    matches!(value, "ruby" | "amethyst" | "ice" | "amber")
}
#[cfg(test)]
mod tests {
    #[test]
    fn local_pins_persist_idempotently_and_keep_entity_namespaces_separate() {
        let settings =
            super::Settings::from_connection(rusqlite::Connection::open_in_memory().unwrap())
                .unwrap();
        let album = noir_domain::LocalPin {
            category: noir_domain::SearchCategory::Albums,
            id: noir_domain::MediaId {
                provider: "yandex".into(),
                value: "42".into(),
            },
        };
        let artist = noir_domain::LocalPin {
            category: noir_domain::SearchCategory::Artists,
            ..album.clone()
        };
        settings.set_local_pin(&album, true).unwrap();
        settings.set_local_pin(&album, true).unwrap();
        settings.set_local_pin(&artist, true).unwrap();
        assert_eq!(
            settings.local_pins().unwrap(),
            [album.clone(), artist.clone()]
        );
        settings.set_local_pin(&album, false).unwrap();
        assert_eq!(settings.local_pins().unwrap(), [artist]);
        let invalid = noir_domain::LocalPin {
            category: noir_domain::SearchCategory::All,
            ..album
        };
        assert!(settings.set_local_pin(&invalid, true).is_err());
    }
    #[test]
    fn local_pins_limit_and_corrupt_data_never_overwrite_existing_state() {
        let settings =
            super::Settings::from_connection(rusqlite::Connection::open_in_memory().unwrap())
                .unwrap();
        let pin = |i: usize| noir_domain::LocalPin {
            category: noir_domain::SearchCategory::Albums,
            id: noir_domain::MediaId {
                provider: "yandex".into(),
                value: i.to_string(),
            },
        };
        for i in 1..=128 {
            settings.set_local_pin(&pin(i), true).unwrap();
        }
        assert!(settings.set_local_pin(&pin(129), true).is_err());
        assert_eq!(settings.local_pins().unwrap().len(), 128);
        settings.set_local_pin(&pin(1), true).unwrap();
        settings.set("local-pins", "broken").unwrap();
        assert!(settings.set_local_pin(&pin(1), true).is_err());
        assert_eq!(settings.get("local-pins").unwrap(), "broken");
    }
    use super::*;
    #[test]
    fn search_history_is_recent_bounded_deduplicated_and_clearable() {
        let settings = Settings::from_connection(Connection::open_in_memory().unwrap()).unwrap();
        for n in 0..30 {
            settings.record_search(&format!("query {n}")).unwrap();
        }
        settings.record_search("  query 20  ").unwrap();
        let rows = settings.search_history();
        assert_eq!(rows.len(), 20);
        assert_eq!(rows[0], "query 20");
        assert_eq!(rows.iter().filter(|s| *s == "query 20").count(), 1);
        assert!(settings.record_search("bad\nquery").is_err());
        settings.clear_search_history().unwrap();
        assert!(settings.search_history().is_empty());
    }
    #[test]
    fn eq_presets_survive_reopen_replace_by_name_and_reject_invalid_values() {
        let settings = Settings::from_connection(Connection::open_in_memory().unwrap()).unwrap();
        let mut eq = noir_domain::EqualizerSettings {
            enabled: true,
            gains_db: [0; 10],
            preamp_db: -3,
        };
        settings.save_equalizer_preset("Вечер", eq.clone()).unwrap();
        eq.gains_db[0] = 5;
        settings.save_equalizer_preset("Вечер", eq.clone()).unwrap();
        let settings = Settings::from_connection(settings.db).unwrap();
        let presets = settings.equalizer_presets();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].settings, eq);
        eq.gains_db[9] = 13;
        assert!(settings.save_equalizer_preset("Invalid", eq).is_err());
        assert_eq!(settings.equalizer_presets().len(), 1);
    }
    #[test]
    fn reduced_motion_persists_without_changing_other_preferences() {
        let settings = Settings::from_connection(Connection::open_in_memory().unwrap()).unwrap();
        assert!(!settings.reduced_motion());
        settings.set_theme("ice").unwrap();
        settings.set_reduced_motion(true).unwrap();
        let settings = Settings::from_connection(settings.db).unwrap();
        assert!(settings.reduced_motion());
        assert_eq!(settings.theme(), "ice");
        settings.set_reduced_motion(false).unwrap();
        assert!(!settings.reduced_motion());
    }
    #[test]
    fn migration_and_validated_theme_roundtrip() {
        let settings = Settings::from_connection(Connection::open_in_memory().unwrap()).unwrap();
        assert_eq!(settings.theme(), "ruby");
        settings.set_theme("ice").unwrap();
        assert_eq!(settings.theme(), "ice");
        assert!(settings.set_theme("unknown").is_err());
        assert_eq!(settings.theme(), "ice");
        let settings = Settings::from_connection(settings.db).unwrap();
        assert_eq!(settings.theme(), "ice");
    }
}
