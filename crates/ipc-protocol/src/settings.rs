use serde::{Deserialize, Serialize};

/// Every setting the application has. A setting is added here only when it has an effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub general: GeneralSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(deny_unknown_fields)]
pub struct GeneralSettings {
    pub theme: Theme,
    pub close_button: CloseButton,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Follow the operating system.
    #[default]
    System,
    Light,
    Dark,
}

/// What the window's close button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum CloseButton {
    /// Close the window and keep running in the tray.
    #[default]
    Tray,
    /// Quit the application.
    Quit,
}

/// A partial update. Fields that are absent keep their current value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
#[serde(deny_unknown_fields)]
pub struct SettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub general: Option<GeneralSettingsPatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, optional_fields))]
#[serde(deny_unknown_fields)]
pub struct GeneralSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_button: Option<CloseButton>,
}

impl SettingsPatch {
    /// True when applying the patch would change nothing.
    pub fn is_empty(&self) -> bool {
        match &self.general {
            None => true,
            Some(general) => general.theme.is_none() && general.close_button.is_none(),
        }
    }
}

impl Settings {
    /// Returns a copy with the patch applied.
    #[must_use]
    pub fn with(mut self, patch: &SettingsPatch) -> Self {
        if let Some(general) = &patch.general {
            if let Some(theme) = general.theme {
                self.general.theme = theme;
            }
            if let Some(close_button) = general.close_button {
                self.general.close_button = close_button;
            }
        }
        self
    }
}
