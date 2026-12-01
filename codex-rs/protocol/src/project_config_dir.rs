//! Names of the per-project configuration directory.

/// Directory, relative to a project root, that holds naicode's project-scoped
/// configuration (`config.toml`, `hooks.json`, `agents/`, `skills/`, `rules/`, ...).
///
/// naicode reads `<project>/.naicode/` instead of upstream Codex's `<project>/.codex/`,
/// matching its `CODEX_HOME` default of `~/.naicode`, so a co-installed upstream Codex and
/// naicode never pick up each other's project configuration.
pub const PROJECT_CONFIG_DIR_NAME: &str = ".naicode";

/// Upstream Codex's project configuration directory.
///
/// naicode does not load configuration from it, but sandboxes keep it read-only alongside
/// [`PROJECT_CONFIG_DIR_NAME`] so an agent cannot rewrite a co-installed Codex's settings.
pub const UPSTREAM_PROJECT_CONFIG_DIR_NAME: &str = ".codex";
