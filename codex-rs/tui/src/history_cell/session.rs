//! Session headers, onboarding guidance, and transcript cards.

use super::*;
use crate::line_truncation::line_width;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::product_palette;
use crate::style::accent_color;
use crate::width::display_width;

/// NAICODE wordmark shown above the session header when the terminal is wide enough.
pub(crate) const NAICODE_ART: &[&str] = &[
    "                               _..._       .-'''-.                                     ",
    "                            .-'_..._''.   '   _    \\ _______                           ",
    "   _..._            .--.  .' .'      '.\\/   /` '.   \\\\  ___ `'.         __.....__      ",
    " .'     '.          |__| / .'          .   |     \\  ' ' |--.\\ \\    .-''         '.    ",
    " .   .-.   .        .--.. '            |   '      |  '| |    \\  '  /     .-''\"'-.  `.  ",
    " |  '   '  |    __  |  || |            \\    \\     / / | |     |  '/     /________\\   \\ ",
    " |  |   |  | .:--.'. |  || |             `.   ` ..' /  | |     |  ||                  |",
    " |  |   |  |/ |   \\ ||  |. '                '-...-'`   | |     ' .'\\ .-------------'",
    " |  |   |  |`\" __ | ||  | \\ '.          .              | |___.' /'  \\    '-.____...---.",
    " |  |   |  | .'.''| ||__|  '. `._____.-'/             /_______.'/    `.             .'  ",
    " |  |   |  |/ /   | |_       `-.______ /              \\_______|/       `''-...... -'    ",
    " |  |   |  |\\ \\._,\\ '/                `                                                 ",
    " '--'   '--' `--'  `\"                                                                   ",
];
/// Widest `NAICODE_ART` row; narrower headers fall back to the one-line brand title.
const NAICODE_ART_WIDTH: usize = 88;

/// Render `lines` inside a border whose inner width is at least `inner_width`.
///
/// This is useful when callers have already clamped their content to a
/// specific width and want the border math centralized here instead of
/// duplicating padding logic in the TUI widgets themselves.
pub(crate) fn with_border_with_inner_width(
    lines: Vec<Line<'static>>,
    inner_width: usize,
) -> Vec<Line<'static>> {
    let max_line_width = lines.iter().map(line_width).max().unwrap_or(0);
    let content_width = inner_width.max(max_line_width);

    let mut out = Vec::with_capacity(lines.len() + 2);
    let border_inner_width = content_width + 2;
    out.push(vec![format!("╭{}╮", "─".repeat(border_inner_width)).dim()].into());

    for line in lines.into_iter() {
        let used_width = line_width(&line);
        let span_count = line.spans.len();
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(span_count + 4);
        spans.push(Span::from("│ ").dim());
        spans.extend(line);
        if used_width < content_width {
            spans.push(Span::from(" ".repeat(content_width - used_width)).dim());
        }
        spans.push(Span::from(" │").dim());
        out.push(Line::from(spans));
    }

    out.push(vec![format!("╰{}╯", "─".repeat(border_inner_width)).dim()].into());

    out
}

/// Brand title shared by the session header and the status card; each owns its own indentation.
///
/// The NAICODE mark uses the product palette accent so it follows `[tui].product_accent`;
/// the relay name uses the contrast-checked transcript accent so it stays readable on light themes.
pub(crate) fn codex_title(version: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(
            "▰▰ NAICODE ▰▰",
            Style::default()
                .fg(product_palette::current().accent)
                .bold(),
        ),
        "  ".into(),
        "酸奶中转站".fg(accent_color()).bold(),
        format!(" v{version}").dim(),
    ]
}

#[derive(Debug)]
struct TooltipHistoryCell {
    tip: String,
    cwd: PathBuf,
}

impl TooltipHistoryCell {
    fn new(tip: String, cwd: &Path) -> Self {
        Self {
            tip,
            cwd: cwd.to_path_buf(),
        }
    }
}

impl HistoryCell for TooltipHistoryCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        visible_lines(self.display_hyperlink_lines(width))
    }

    fn display_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        let indent = "  ";
        let indent_width = display_width(indent);
        let wrap_width = usize::from(width.max(1))
            .saturating_sub(indent_width)
            .max(1);
        let lines = crate::tooltips::render_tooltip_lines(&self.tip, wrap_width, &self.cwd);

        prefix_hyperlink_lines(lines, indent.into(), indent.into())
    }

    fn transcript_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        self.display_hyperlink_lines(width)
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        vec![Line::from(format!("提示：{}", self.tip))]
    }
}

/// Startup metadata, including prior-session summaries and available usage resets.
#[derive(Debug)]
pub(crate) struct SessionNoticeCell(pub(crate) PlainHistoryCell);

impl HistoryCell for SessionNoticeCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.0.display_lines(width)
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        self.0.raw_lines()
    }
}

/// Fork lineage that stays with the session header when older history is prepended.
#[derive(Debug)]
pub(crate) struct ForkedThreadHistoryCell(pub(crate) PlainHistoryCell);

impl HistoryCell for ForkedThreadHistoryCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.0.display_lines(width)
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        self.0.raw_lines()
    }
}

#[derive(Debug)]
pub struct SessionInfoCell(CompositeHistoryCell);

/// Fullscreen transcript presentation omits tips; scrollback retains the original cells.
pub(crate) fn fullscreen_session_lines(
    cell: &dyn HistoryCell,
    width: u16,
    detailed: bool,
    mode: HistoryRenderMode,
) -> Vec<HyperlinkLine> {
    if let Some(info) = cell.as_any().downcast_ref::<SessionInfoCell>() {
        let mut lines = Vec::new();
        for part in &info.0.parts {
            if part.as_any().is::<TooltipHistoryCell>() {
                continue;
            }
            let part_lines = fullscreen_session_lines(part.as_ref(), width, detailed, mode);
            if !part_lines.is_empty() {
                if !lines.is_empty() {
                    lines.push(HyperlinkLine::from(""));
                }
                lines.extend(part_lines);
            }
        }
        lines
    } else if detailed || mode == HistoryRenderMode::Rich {
        cell.retained_hyperlink_lines(width, detailed)
    } else {
        cell.display_hyperlink_lines_for_mode(width, mode)
    }
}

impl HistoryCell for SessionInfoCell {
    fn compact_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        self.0.compact_hyperlink_lines(width)
    }

    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.0.display_lines(width)
    }

    fn display_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        self.0.display_hyperlink_lines(width)
    }

    fn desired_height(&self, width: u16) -> u16 {
        self.0.desired_height(width)
    }

    fn transcript_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.0.transcript_lines(width)
    }

    fn transcript_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        self.0.transcript_hyperlink_lines(width)
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        self.0.raw_lines()
    }
}

/// Session-level cells that stay ahead of every loaded transcript page.
pub(crate) fn is_session_history_prefix_cell(cell: &dyn HistoryCell) -> bool {
    cell.as_any().is::<SessionInfoCell>()
        || cell.as_any().is::<SessionHeaderHistoryCell>()
        || cell.as_any().is::<ForkedThreadHistoryCell>()
}

#[expect(
    clippy::too_many_arguments,
    reason = "keep local preferences separate while the legacy Config parameter is still required"
)]
pub(crate) fn new_session_info(
    config: &Config,
    local_settings: &crate::local_settings::LocalSettings,
    requested_model: &str,
    model_display_name: &str,
    session: &ThreadSessionState,
    is_first_event: bool,
    tooltip_override: Option<String>,
    auth_plan: Option<PlanType>,
) -> SessionInfoCell {
    // Header rendered as history (so it appears at the very top). Only fresh sessions show the
    // NAICODE wordmark; /clear, resume, fork, and replay keep the compact title.
    let header = SessionHeaderHistoryCell::new(
        model_display_name.to_string(),
        session.reasoning_effort.clone(),
        session.cwd.to_path_buf(),
        CODEX_CLI_VERSION,
    )
    .with_yolo_mode(has_yolo_permissions(
        session.approval_policy,
        &session.permission_profile,
    ))
    .with_logo_art(is_first_event);
    let mut parts: Vec<Box<dyn HistoryCell>> = vec![Box::new(header)];

    if is_first_event && local_settings.tui.show_tooltips {
        // Help lines below the header (new copy and list)
        let help_lines: Vec<Line<'static>> = vec![
            "  开始前，请描述任务或尝试以下命令之一：".dim().into(),
            Line::from(""),
            Line::from(vec![
                "  ".into(),
                "/init".into(),
                " - 创建包含 NaiCode 使用说明的 AGENTS.md 文件".dim(),
            ]),
            Line::from(vec![
                "  ".into(),
                "/status".into(),
                " - 显示当前会话配置".dim(),
            ]),
            Line::from(vec![
                "  ".into(),
                "/permissions".into(),
                " - 选择允许 NaiCode 执行的操作".dim(),
            ]),
            Line::from(vec![
                "  ".into(),
                "/model".into(),
                " - 选择使用的模型和推理强度".dim(),
            ]),
            Line::from(vec![
                "  ".into(),
                "/review".into(),
                " - 审查改动并发现问题".dim(),
            ]),
        ];

        parts.push(Box::new(PlainHistoryCell { lines: help_lines }));
    } else if !is_first_event {
        if local_settings.tui.show_tooltips
            && let Some(tooltips) = tooltip_override
                .or_else(|| tooltips::get_tooltip(auth_plan, &local_settings.tui.keymap))
                .map(|tip| TooltipHistoryCell::new(tip, &config.cwd))
        {
            parts.push(Box::new(tooltips));
        }
        if requested_model != session.model.as_str() {
            let lines = vec![
                "模型已更改：".magenta().bold().into(),
                format!("请求的模型：{requested_model}").into(),
                format!("实际使用：{}", session.model).into(),
            ];
            parts.push(Box::new(PlainHistoryCell { lines }));
        }
    }

    SessionInfoCell(CompositeHistoryCell { parts })
}

pub(crate) fn is_yolo_mode(config: &Config) -> bool {
    has_yolo_permissions(
        AskForApproval::from(config.permissions.approval_policy.value()),
        &config.permissions.effective_permission_profile(),
    )
}

pub(crate) fn has_yolo_permissions(
    approval_policy: AskForApproval,
    permission_profile: &PermissionProfile,
) -> bool {
    approval_policy == AskForApproval::Never
        && matches!(
            permission_profile,
            PermissionProfile::Disabled
                | PermissionProfile::Managed {
                    file_system: ManagedFileSystemPermissions::Unrestricted,
                    network: NetworkSandboxPolicy::Enabled,
                }
        )
}
/// The fresh terminal header marks the start of visible scrollback after Ctrl+L.
/// It has no transcript representation because the original session header is still retained.
#[derive(Debug)]
pub(crate) struct ClearScreenHeader(pub(crate) SessionHeaderHistoryCell);

impl HistoryCell for ClearScreenHeader {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.0.display_lines(width)
    }

    fn live_raw_lines(&self) -> Vec<Line<'static>> {
        self.0.raw_lines()
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        Vec::new()
    }

    fn transcript_lines(&self, _width: u16) -> Vec<Line<'static>> {
        Vec::new()
    }
}

/// Session banner with a model label already resolved for presentation by its caller.
#[derive(Debug)]
pub(crate) struct SessionHeaderHistoryCell {
    version: &'static str,
    model: String,
    reasoning_effort: Option<ReasoningEffortConfig>,
    directory: PathBuf,
    yolo_mode: bool,
    /// Whether wide terminals render the multi-row NAICODE wordmark instead of the title row.
    logo_art: bool,
}

impl SessionHeaderHistoryCell {
    pub(crate) fn new(
        model: String,
        reasoning_effort: Option<ReasoningEffortConfig>,
        directory: PathBuf,
        version: &'static str,
    ) -> Self {
        Self {
            version,
            model,
            reasoning_effort,
            directory,
            yolo_mode: false,
            logo_art: true,
        }
    }

    pub(crate) fn with_yolo_mode(mut self, yolo_mode: bool) -> Self {
        self.yolo_mode = yolo_mode;
        self
    }

    /// Keeps the wordmark for fresh sessions; resumed and cleared sessions use the title row.
    pub(crate) fn with_logo_art(mut self, logo_art: bool) -> Self {
        self.logo_art = logo_art;
        self
    }

    fn format_directory(&self, max_width: Option<usize>) -> String {
        Self::format_directory_inner(&self.directory, max_width)
    }

    pub(crate) fn format_directory_inner(directory: &Path, max_width: Option<usize>) -> String {
        let formatted = if let Some(rel) = relativize_to_home(directory) {
            if rel.as_os_str().is_empty() {
                "~".to_string()
            } else {
                format!("~{}{}", std::path::MAIN_SEPARATOR, rel.display())
            }
        } else {
            directory.display().to_string()
        };

        if let Some(max_width) = max_width {
            if max_width == 0 {
                return String::new();
            }
            if display_width(formatted.as_str()) > max_width {
                return crate::text_formatting::center_truncate_path(&formatted, max_width);
            }
        }

        formatted
    }

    fn reasoning_label(&self) -> Option<&str> {
        self.reasoning_effort
            .as_ref()
            .map(ReasoningEffortConfig::as_str)
    }
}

impl HistoryCell for SessionHeaderHistoryCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        let width = usize::from(width);
        let mut lines = vec![Line::default()];
        if self.logo_art && width >= NAICODE_ART_WIDTH + 2 {
            let logo_style = Style::default()
                .fg(product_palette::current().accent)
                .bold();
            lines.extend(
                NAICODE_ART
                    .iter()
                    .map(|row| Line::from(vec!["  ".into(), Span::styled(*row, logo_style)])),
            );
        } else {
            let mut title = vec!["  ".into()];
            title.extend(codex_title(self.version));
            lines.push(Line::from(title));
        }
        lines.push(Line::from(vec![
            "     ".into(),
            self.format_directory(Some(width.saturating_sub(/*rhs*/ 5)))
                .dim(),
        ]));
        if self.yolo_mode {
            lines.push(Line::from(vec![
                "  权限：".dim(),
                "YOLO 模式".magenta().bold(),
            ]));
        }
        lines
            .into_iter()
            .map(|line| truncate_line_with_ellipsis_if_overflow(line, width))
            .collect()
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        let mut lines = vec![
            Line::from(format!("NaiCode (v{})", self.version)),
            Line::from(format!(
                "model: {}{}",
                self.model,
                self.reasoning_label()
                    .map(|reasoning| format!(" {reasoning}"))
                    .unwrap_or_default()
            )),
            Line::from(format!(
                "directory: {}",
                self.format_directory(/*max_width*/ None)
            )),
        ];
        if self.yolo_mode {
            lines.push(Line::from("permissions: YOLO 模式"));
        }
        lines
    }
}

#[cfg(test)]
#[path = "session_transcript_tests.rs"]
mod transcript_tests;
