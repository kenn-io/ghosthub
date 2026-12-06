//! Display-only and attach-only persistence records.
//!
//! Persisted records never carry creation, repair, kill, or SSH lease
//! authority. Cold-start restoration resolves attach-only descriptors against
//! fresh published inventory.

use serde::{Deserialize, Serialize};

/// Multiplexer backend label for persisted attach-only descriptors and history.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PersistedBackend {
    Tmux,
    Herdr,
    Zellij,
    Rex,
}

impl PersistedBackend {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tmux => "tmux",
            Self::Herdr => "herdr",
            Self::Zellij => "zellij",
            Self::Rex => "rex",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "tmux" => Some(Self::Tmux),
            "herdr" => Some(Self::Herdr),
            "zellij" => Some(Self::Zellij),
            "rex" => Some(Self::Rex),
            _ => None,
        }
    }
}

/// High-frequency window position and size state, coalesced by `window_key`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometryRecord {
    pub window_key: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub updated_at_ms: i64,
}

/// Attach-only descriptor of the logical target shown in a scene.
///
/// Contains no `CreateOnce`, `AttachPlan`, `RepairOrOpen`, live tmux identity,
/// or SSH lease authority.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SceneSelectionRecord {
    pub scene_key: String,
    pub host_id: String,
    pub endpoint: String,
    pub backend: PersistedBackend,
    pub session_name: String,
    pub socket_name: Option<String>,
    pub worktree_path: Option<String>,
    pub worktree_generation: Option<String>,
    pub directory_path: Option<String>,
    pub updated_at_ms: i64,
}

/// Display-only presentation history and last-viewed timestamp.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PresentationHistoryRecord {
    pub host_id: String,
    pub scoped_key: String,
    pub display_name: String,
    pub backend: PersistedBackend,
    pub last_viewed_at_ms: i64,
}

/// Durable low-frequency record committed with explicit async acknowledgement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DurableRecord {
    pub namespace: String,
    pub record_key: String,
    pub value_json: String,
    pub updated_at_ms: i64,
}

/// Stable key used to coalesce high-frequency, low-value UI writes.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CoalesceKey {
    WindowGeometry { window_key: String },
    SceneSelection { scene_key: String },
    PresentationHistory { host_id: String, scoped_key: String },
    LastViewed { host_id: String, scoped_key: String },
}

/// High-frequency, low-value persistence intent that coalesces by stable key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CoalescedWrite {
    WindowGeometry(WindowGeometryRecord),
    ClearWindowGeometry {
        window_key: String,
    },
    SceneSelection(SceneSelectionRecord),
    ClearSceneSelection {
        scene_key: String,
    },
    PresentationHistory(PresentationHistoryRecord),
    LastViewed {
        host_id: String,
        scoped_key: String,
        last_viewed_at_ms: i64,
    },
}

impl CoalescedWrite {
    #[must_use]
    pub fn key(&self) -> CoalesceKey {
        match self {
            Self::WindowGeometry(record) => CoalesceKey::WindowGeometry {
                window_key: record.window_key.clone(),
            },
            Self::ClearWindowGeometry { window_key } => CoalesceKey::WindowGeometry {
                window_key: window_key.clone(),
            },
            Self::SceneSelection(record) => CoalesceKey::SceneSelection {
                scene_key: record.scene_key.clone(),
            },
            Self::ClearSceneSelection { scene_key } => CoalesceKey::SceneSelection {
                scene_key: scene_key.clone(),
            },
            Self::PresentationHistory(record) => CoalesceKey::PresentationHistory {
                host_id: record.host_id.clone(),
                scoped_key: record.scoped_key.clone(),
            },
            Self::LastViewed {
                host_id,
                scoped_key,
                ..
            } => CoalesceKey::LastViewed {
                host_id: host_id.clone(),
                scoped_key: scoped_key.clone(),
            },
        }
    }
}

/// Low-frequency durable write committed in FIFO order with explicit
/// asynchronous acknowledgement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DurableWrite {
    UpsertRecord(DurableRecord),
    DeleteRecord {
        namespace: String,
        record_key: String,
    },
    DeleteNamespace {
        namespace: String,
    },
    ClearPresentationHistoryForHost {
        host_id: String,
    },
}

/// Monotonic identifier assigned to each accepted durable write.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DurableWriteId(pub(crate) u64);

impl DurableWriteId {
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}
