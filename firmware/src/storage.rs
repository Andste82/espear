//! Keeps the settings in flash.

use anyhow::Result;
use esp_idf_svc::{
    nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault},
    sys::{self, esp},
};
use espear_core::{
    password,
    settings::{self, Kind, Setting, Settings, RTSP_PASSWORD},
};
use rtsp_server::Password;

use crate::{random, rtsp, BOARD};

pub struct Storage {
    flash: EspNvs<NvsDefault>,
    settings: Settings,
}

impl Storage {
    /// Damaged or no longer valid values fall back to their default.
    pub fn load() -> Result<Self> {
        let flash = EspNvs::new(EspDefaultNvsPartition::take()?, "settings", true)?;
        let mut settings = Settings::new(BOARD.chip);
        for setting in settings::ALL {
            match read(&flash, setting) {
                Ok(None) => {}
                Ok(Some(value)) => {
                    if let Err(error) = settings.set(setting, &value) {
                        log::warn!("Settings: ignoring the stored value, {error}");
                    }
                }
                Err(error) => log::warn!("Settings: cannot read {}: {error}", setting.name),
            }
        }
        Ok(Self { flash, settings })
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Checks the value, then stores it. Of the device's own passwords only
    /// the hash is kept.
    pub fn set(&mut self, setting: &'static Setting, value: &str) -> Result<()> {
        setting.check(value)?;
        let hash;
        let value = if setting.kind == Kind::Password && !value.is_empty() {
            hash = if *setting == RTSP_PASSWORD {
                // The login of RTSP needs exactly this hash.
                password::to_hex(&Password::new(rtsp::USER, value).hash())
            } else {
                password::hash(value, random())
            };
            &hash
        } else {
            value
        };
        if value == self.settings.default_of(setting) {
            self.flash.remove(setting.name)?;
        } else {
            self.flash.set_str(setting.name, value)?;
        }
        self.settings.set(setting, value)?;
        Ok(())
    }
}

fn read(flash: &EspNvs<NvsDefault>, setting: &Setting) -> Result<Option<String>> {
    // Includes the zero at the end
    let Some(len) = flash.str_len(setting.name)? else {
        return Ok(None);
    };
    let mut buffer = vec![0; len];
    let value = flash.get_str(setting.name, &mut buffer)?;
    Ok(value.map(str::to_owned))
}

/// Deletes everything the device has stored. It has to restart afterwards.
pub fn erase() -> Result<()> {
    // SAFETY: closes the storage first, later calls to it fail with an error code.
    esp!(unsafe { sys::nvs_flash_erase() })?;
    Ok(())
}
