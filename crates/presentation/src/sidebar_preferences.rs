//! Agent-owned Sidebar display preferences, separate from pin membership.
use serde::{Deserialize, Serialize};
use tekes_agent_contract::{Error, Result, SessionAddress, require};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarSort {
    #[default]
    RecentActivity,
    TitleAscending,
    TitleDescending,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarGroupBy {
    None,
    #[default]
    Folder,
    Time,
    Activity,
    Endpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarTimeBucket {
    Today,
    Yesterday,
    Last7Days,
    Last30Days,
    Older,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarActivityBucket {
    WaitingForInput,
    Running,
    Queued,
    Failed,
    Idle,
    NotStarted,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum SidebarGroupKey {
    Pinned,
    All,
    Folder(crate::SidebarFolderKey),
    Time(SidebarTimeBucket),
    Activity(SidebarActivityBucket),
    Endpoint(String),
    Archived,
}

impl SidebarGroupKey {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Folder(folder) => folder.validate(),
            Self::Endpoint(id) => require(
                !id.trim().is_empty(),
                "Sidebar endpoint group key is required",
            ),
            Self::Pinned | Self::All | Self::Time(_) | Self::Activity(_) | Self::Archived => Ok(()),
        }
    }
}

fn default_pinned_expanded() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSidebarPreferences {
    #[serde(default)]
    group_by: Option<SidebarGroupBy>,
    #[serde(default)]
    group_by_folder: Option<bool>,
    #[serde(default)]
    collapsed_folders: Vec<crate::SidebarFolderKey>,
    #[serde(default)]
    collapsed_groups: Vec<SidebarGroupKey>,
    #[serde(default)]
    sort: SidebarSort,
    #[serde(default)]
    pin_order: Vec<SessionAddress>,
    #[serde(default = "default_pinned_expanded")]
    pinned_expanded: bool,
    #[serde(default)]
    show_archived: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "RawSidebarPreferences")]
pub struct SidebarPreferences {
    #[serde(default)]
    pub group_by: SidebarGroupBy,
    #[serde(default)]
    pub group_by_folder: bool,
    #[serde(default)]
    pub collapsed_folders: Vec<crate::SidebarFolderKey>,
    #[serde(default)]
    pub collapsed_groups: Vec<SidebarGroupKey>,
    pub sort: SidebarSort,
    pub pin_order: Vec<SessionAddress>,
    pub pinned_expanded: bool,
    #[serde(default)]
    pub show_archived: bool,
}

impl From<RawSidebarPreferences> for SidebarPreferences {
    fn from(raw: RawSidebarPreferences) -> Self {
        let group_by = match (raw.group_by, raw.group_by_folder) {
            (Some(mode), _) => mode,
            (None, Some(true)) => SidebarGroupBy::Folder,
            (None, Some(false) | None) => SidebarGroupBy::None,
        };
        let group_by_folder = group_by == SidebarGroupBy::Folder;

        let mut collapsed_folders = raw.collapsed_folders;
        let mut collapsed_groups = raw.collapsed_groups;
        for group in &collapsed_groups {
            if let SidebarGroupKey::Folder(folder) = group
                && !collapsed_folders.iter().any(|f| f == folder)
            {
                collapsed_folders.push(folder.clone());
            }
        }
        for folder in &collapsed_folders {
            let key = SidebarGroupKey::Folder(folder.clone());
            if !collapsed_groups.iter().any(|g| g == &key) {
                collapsed_groups.push(key);
            }
        }

        Self {
            group_by,
            group_by_folder,
            collapsed_folders,
            collapsed_groups,
            sort: raw.sort,
            pin_order: raw.pin_order,
            pinned_expanded: raw.pinned_expanded,
            show_archived: raw.show_archived,
        }
    }
}

impl Default for SidebarPreferences {
    fn default() -> Self {
        Self {
            group_by: SidebarGroupBy::Folder,
            group_by_folder: true,
            collapsed_folders: vec![],
            collapsed_groups: vec![],
            sort: SidebarSort::default(),
            pin_order: vec![],
            pinned_expanded: true,
            show_archived: false,
        }
    }
}

impl SidebarPreferences {
    pub fn set_group_by(&mut self, mode: SidebarGroupBy) {
        self.group_by = mode;
        self.group_by_folder = mode == SidebarGroupBy::Folder;
    }

    pub fn set_group_by_folder(&mut self, enabled: bool) {
        self.set_group_by(if enabled {
            SidebarGroupBy::Folder
        } else {
            SidebarGroupBy::None
        });
    }

    pub fn is_group_collapsed(&self, key: &SidebarGroupKey) -> bool {
        match key {
            SidebarGroupKey::Pinned => !self.pinned_expanded,
            SidebarGroupKey::Folder(folder) => {
                self.collapsed_groups.iter().any(|g| g == key)
                    || self.collapsed_folders.iter().any(|f| f == folder)
            }
            _ => self.collapsed_groups.iter().any(|g| g == key),
        }
    }

    pub fn set_group_collapsed(&mut self, key: SidebarGroupKey, collapsed: bool) {
        match &key {
            SidebarGroupKey::Pinned => {
                self.pinned_expanded = !collapsed;
            }
            SidebarGroupKey::Folder(folder) => {
                if collapsed {
                    if !self.collapsed_folders.iter().any(|f| f == folder) {
                        self.collapsed_folders.push(folder.clone());
                    }
                    if !self.collapsed_groups.iter().any(|g| g == &key) {
                        self.collapsed_groups.push(key);
                    }
                } else {
                    self.collapsed_folders.retain(|f| f != folder);
                    self.collapsed_groups.retain(|g| g != &key);
                }
            }
            _ => {
                if collapsed {
                    if !self.collapsed_groups.iter().any(|g| g == &key) {
                        self.collapsed_groups.push(key);
                    }
                } else {
                    self.collapsed_groups.retain(|g| g != &key);
                }
            }
        }
    }

    fn validate_collections(&self) -> Result<()> {
        let mut folders = std::collections::BTreeSet::new();
        for key in &self.collapsed_folders {
            key.validate()?;
            require(folders.insert(key), "duplicate collapsed Sidebar folder")?;
        }
        let mut groups = std::collections::BTreeSet::new();
        for key in &self.collapsed_groups {
            key.validate()?;
            require(groups.insert(key), "duplicate collapsed Sidebar group")?;
        }
        let mut seen = std::collections::BTreeSet::new();
        for address in &self.pin_order {
            require(
                !address.endpoint_id.is_empty()
                    && !address.session_id.is_empty()
                    && seen.insert(address),
                "invalid or duplicate Sidebar pin order",
            )?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        require(
            self.group_by_folder == (self.group_by == SidebarGroupBy::Folder),
            "conflicting Sidebar group_by and group_by_folder",
        )?;
        self.validate_collections()
    }

    /// Synchronizes legacy `group_by_folder` / `group_by` and `collapsed_folders` /
    /// `collapsed_groups` when a public caller mutates only one representation relative to
    /// `expected`, rejecting simultaneous conflicting mutations to both fields.
    pub fn reconcile_with_expected(&self, expected: &Self) -> Result<Self> {
        self.validate_collections()?;
        let mut normalized = self.clone();
        let group_by_changed = self.group_by != expected.group_by;
        let group_by_folder_changed = self.group_by_folder != expected.group_by_folder;
        match (group_by_changed, group_by_folder_changed) {
            (false, false) => {}
            (true, false) => {
                normalized.group_by_folder = self.group_by == SidebarGroupBy::Folder;
            }
            (false, true) => {
                if self.group_by_folder {
                    normalized.group_by = SidebarGroupBy::Folder;
                } else {
                    normalized.group_by = if expected.group_by != SidebarGroupBy::Folder {
                        expected.group_by
                    } else {
                        SidebarGroupBy::None
                    };
                }
            }
            (true, true) => {
                require(
                    self.group_by_folder == (self.group_by == SidebarGroupBy::Folder),
                    "conflicting Sidebar group_by and group_by_folder",
                )?;
            }
        }
        normalized.reconcile_folder_collapse(expected)
    }

    /// Synchronizes `collapsed_folders` and `SidebarGroupKey::Folder` entries in `collapsed_groups`
    /// when a public caller mutates only one representation relative to `expected`.
    pub fn reconcile_folder_collapse(&self, expected: &Self) -> Result<Self> {
        self.validate()?;
        let expected_folders: std::collections::BTreeSet<&crate::SidebarFolderKey> =
            expected.collapsed_folders.iter().collect();
        let next_folders: std::collections::BTreeSet<&crate::SidebarFolderKey> =
            self.collapsed_folders.iter().collect();
        let expected_group_folders: std::collections::BTreeSet<&crate::SidebarFolderKey> = expected
            .collapsed_groups
            .iter()
            .filter_map(|key| match key {
                SidebarGroupKey::Folder(folder) => Some(folder),
                _ => None,
            })
            .collect();
        let next_group_folders: std::collections::BTreeSet<&crate::SidebarFolderKey> = self
            .collapsed_groups
            .iter()
            .filter_map(|key| match key {
                SidebarGroupKey::Folder(folder) => Some(folder),
                _ => None,
            })
            .collect();

        let mut normalized = self.clone();
        if next_folders == next_group_folders {
            // Already synchronized.
        } else if next_folders == expected_folders && next_group_folders != expected_group_folders {
            normalized.collapsed_folders = self
                .collapsed_groups
                .iter()
                .filter_map(|key| match key {
                    SidebarGroupKey::Folder(folder) => Some(folder.clone()),
                    _ => None,
                })
                .collect();
        } else if next_group_folders == expected_group_folders && next_folders != expected_folders {
            let mut reconciled_groups =
                Vec::with_capacity(self.collapsed_groups.len() + self.collapsed_folders.len());
            let mut present_folders = std::collections::BTreeSet::new();
            for key in &self.collapsed_groups {
                match key {
                    SidebarGroupKey::Folder(folder) => {
                        if next_folders.contains(folder) {
                            present_folders.insert(folder.clone());
                            reconciled_groups.push(key.clone());
                        }
                    }
                    _ => reconciled_groups.push(key.clone()),
                }
            }
            for folder in &self.collapsed_folders {
                if !present_folders.contains(folder) {
                    reconciled_groups.push(SidebarGroupKey::Folder(folder.clone()));
                }
            }
            normalized.collapsed_groups = reconciled_groups;
        } else {
            return Err(Error::Protocol(
                "conflicting Sidebar collapsed_folders and collapsed_groups".into(),
            ));
        }
        normalized.validate()?;
        Ok(normalized)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarPreferencesSnapshot {
    pub revision: u64,
    pub preferences: SidebarPreferences,
}

impl Default for SidebarPreferencesSnapshot {
    fn default() -> Self {
        Self {
            revision: 1,
            preferences: SidebarPreferences::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarPreferenceChange {
    pub expected: SidebarPreferencesSnapshot,
    pub value: SidebarPreferences,
}
