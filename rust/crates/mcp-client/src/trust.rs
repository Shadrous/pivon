use pivon_tools::ToolCapability;
use serde::{Deserialize, Serialize};

/// Trust classification for an MCP server and all tools it exposes.
///
/// User-configured `mcp_servers.json` entries and community `uvx`/`npx` servers
/// default to [`McpTrustTier::UntrustedExternal`]. First-party curated local
/// binaries may be granted `CuratedLocal*` trust only after catalog/hash
/// verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTrustTier {
    /// Arbitrary external program: mutating, unrestricted external capability,
    /// blocked offline, and terminated on internet-revocation hooks.
    #[default]
    UntrustedExternal,
    /// Curated first-party local read-only server: non-mutating, local-only
    /// capability, allowed offline, and exempt from internet-revocation hooks.
    CuratedLocalReadOnly,
    /// Curated first-party local mutating server: mutating, local-only
    /// capability, allowed offline, and exempt from internet-revocation hooks.
    CuratedLocalMutating,
}

impl McpTrustTier {
    /// Whether tools from this server may mutate state and require approval.
    pub fn is_mutating(self) -> bool {
        match self {
            Self::CuratedLocalReadOnly => false,
            Self::CuratedLocalMutating | Self::UntrustedExternal => true,
        }
    }

    /// Capability required by tools from this server.
    pub fn capability(self) -> ToolCapability {
        match self {
            Self::CuratedLocalReadOnly | Self::CuratedLocalMutating => ToolCapability::LocalOnly,
            Self::UntrustedExternal => ToolCapability::UnrestrictedExternal,
        }
    }

    /// Whether this server is permitted to start and run while offline.
    pub fn allowed_offline(self) -> bool {
        match self {
            Self::CuratedLocalReadOnly | Self::CuratedLocalMutating => true,
            Self::UntrustedExternal => false,
        }
    }

    /// Whether an online-to-offline policy transition must kill this server.
    pub fn kill_on_policy_revocation(self) -> bool {
        match self {
            Self::UntrustedExternal => true,
            Self::CuratedLocalReadOnly | Self::CuratedLocalMutating => false,
        }
    }
}
