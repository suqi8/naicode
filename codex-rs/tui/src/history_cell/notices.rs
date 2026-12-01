//! Informational, warning, update, and policy notice history cells.

use super::*;
use crate::style::accent_color;
use crate::terminal_hyperlinks::LineWrapPolicy;
use crate::terminal_hyperlinks::remap_source_wrapped_line;
use crate::wrapping::adaptive_wrap_line_to_width;

#[cfg_attr(not(test), allow(dead_code))]
const RECAP_HEADING: &str = "对话回顾";

#[cfg_attr(debug_assertions, allow(dead_code))]
#[derive(Debug)]
pub(crate) struct UpdateAvailableHistoryCell {
    latest_version: String,
    update_action: Option<UpdateAction>,
}

#[cfg_attr(debug_assertions, allow(dead_code))]
impl UpdateAvailableHistoryCell {
    pub(crate) fn new(latest_version: String, update_action: Option<UpdateAction>) -> Self {
        Self {
            latest_version,
            update_action,
        }
    }
}

impl HistoryCell for UpdateAvailableHistoryCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        use ratatui_macros::line;
        use ratatui_macros::text;
        let update_instruction = if let Some(update_action) = self.update_action {
            line![
                "运行 ",
                update_action.command_str().fg(accent_color()),
                " 进行更新。"
            ]
        } else {
            line![
                "访问 ",
                "https://github.com/suqi8/naicode"
                    .fg(accent_color())
                    .underlined(),
                " 查看安装方式。"
            ]
        };

        let content = text![
            line![
                "✨\u{200A}".bold().fg(accent_color()),
                "有可用更新！".bold().fg(accent_color()),
                " ",
                format!("{CODEX_CLI_VERSION} -> {}", self.latest_version).bold(),
            ],
            update_instruction,
            "",
            "查看完整发行说明：",
            "https://github.com/suqi8/naicode/releases/latest"
                .fg(accent_color())
                .underlined(),
        ];

        let inner_width = content
            .width()
            .min(usize::from(width.saturating_sub(4)))
            .max(1);
        let lines = adaptive_wrap_lines(content.lines, RtOptions::new(inner_width));
        with_border_with_inner_width(lines, inner_width)
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        let update_instruction = if let Some(update_action) = self.update_action {
            format!("运行 {} 进行更新。", update_action.command_str())
        } else {
            "访问 https://github.com/suqi8/naicode 查看安装方式。".to_string()
        };
        vec![
            Line::from("有可用更新！"),
            Line::from(format!("{CODEX_CLI_VERSION} -> {}", self.latest_version)),
            Line::from(update_instruction),
            Line::from(""),
            Line::from("查看完整发行说明："),
            Line::from("https://github.com/suqi8/naicode/releases/latest"),
        ]
    }

    fn display_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        crate::terminal_hyperlinks::annotate_web_urls(self.display_lines(width))
    }

    fn transcript_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        self.display_hyperlink_lines(width)
    }
}
pub(crate) fn new_warning_event(message: String) -> WarningHistoryCell {
    let style = crate::style::status_style(crate::style::StatusTone::Attention);
    WarningHistoryCell {
        server_version_notice: false,
        visible_in_transcript: false,
        key: message.clone(),
        diagnostic: message.clone(),
        details: PrefixedWrappedHistoryCell::new(
            message.set_style(style),
            "⚠ ".set_style(style),
            "  ",
        ),
    }
}

pub(crate) fn new_visible_warning_event(message: String) -> WarningHistoryCell {
    WarningHistoryCell {
        visible_in_transcript: true,
        ..new_warning_event(message)
    }
}

pub(crate) fn new_server_version_warning(
    notice: crate::status::remote_connection::ServerVersionNotice,
) -> WarningHistoryCell {
    let key = notice.message.clone();
    let style = crate::style::status_style(crate::style::StatusTone::Attention);
    let mut lines = vec![Line::from(notice.message.set_style(style))];
    if notice.offer_update {
        lines.push(Line::from(
            "使用 /daemon 管理本地后台服务。".fg(accent_color()),
        ));
        lines.push(Line::from(
            "更新可能会中断正在进行或排队中的工作。".set_style(style),
        ));
    }
    WarningHistoryCell {
        server_version_notice: true,
        visible_in_transcript: false,
        key,
        diagnostic: lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
        details: PrefixedWrappedHistoryCell::new(Text::from(lines), "⚠ ".set_style(style), "  "),
    }
}

#[derive(Debug)]
pub(crate) struct SafetyAccessBlockCell {
    title: &'static str,
    pub(crate) explanation: Option<String>,
    body: &'static str,
    actions: &'static [(&'static str, &'static str)],
}

const SAFETY_ACCESS_BLOCK_TITLE: &str = "无法显示此内容";
const SAFETY_ACCESS_BLOCK_LEARN_MORE_URL: &str = "https://help.openai.com/en/articles/20001326";

pub(crate) fn new_safety_access_block_event() -> SafetyAccessBlockCell {
    SafetyAccessBlockCell {
        title: SAFETY_ACCESS_BLOCK_TITLE,
        explanation: Some(
            "对于涉及生物研究以及可能带来安全风险的应用，我们会格外谨慎。".into(),
        ),
        body: "符合条件的研究人员可以申请可信访问权限。",
        actions: &[
            (
                "可信访问",
                "https://chatgpt.com/r/b749fb02595e04c3007a54375f3f4374",
            ),
            ("了解更多", SAFETY_ACCESS_BLOCK_LEARN_MORE_URL),
        ],
    }
}

pub(crate) fn new_cyber_policy_error_event(
    notice: crate::daybreak::Notice,
) -> SafetyAccessBlockCell {
    use crate::daybreak::Notice;
    let (body, actions): (_, &'static [(&str, &str)]) = match notice {
        Notice::Apply => (
            "如果你在从事经授权的安全工作，可以申请 Daybreak 以获得更宽泛的访问权限。",
            &[
                ("了解更多", SAFETY_ACCESS_BLOCK_LEARN_MORE_URL),
                (
                    "申请 Daybreak",
                    "https://chatgpt.com/admin/status-and-access",
                ),
            ],
        ),
        Notice::Disabled => (
            "Daybreak 当前未开启。如果你在从事经授权的安全工作，请开启后重试你的请求。",
            &[("了解更多", SAFETY_ACCESS_BLOCK_LEARN_MORE_URL)],
        ),
        Notice::Astra => (
            "Daybreak 不适用于 Astra，部分网络安全请求可能仍会受限。",
            &[(
                "了解更多",
                "https://help.openai.com/en/articles/20001258-openai-daybreak-trusted-access-for-cyber-overview#reduced-refusals-behavior-by-model",
            )],
        ),
        Notice::Enabled => (
            "即使已开启 Daybreak，部分网络安全请求仍会受限。",
            &[("了解更多", SAFETY_ACCESS_BLOCK_LEARN_MORE_URL)],
        ),
    };
    SafetyAccessBlockCell {
        title: SAFETY_ACCESS_BLOCK_TITLE,
        explanation: (notice == Notice::Apply)
            .then(|| "对于部分网络安全请求，我们会格外谨慎。".into()),
        body,
        actions,
    }
}

impl SafetyAccessBlockCell {
    fn message(&self) -> String {
        match &self.explanation {
            Some(explanation) => format!("{explanation}{}", self.body),
            None => self.body.to_owned(),
        }
    }
}

impl HistoryCell for SafetyAccessBlockCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        visible_lines(self.display_hyperlink_lines(width))
    }

    fn display_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        let mut lines = vec![HyperlinkLine::new(
            vec!["ⓘ ".fg(accent_color()), self.title.bold()].into(),
        )];
        let body = Line::from(vec!["  ".into(), self.message().dim()]);
        let wrap_width = width.saturating_sub(2).max(1) as usize;
        let wrapped = adaptive_wrap_line(
            &body,
            RtOptions::new(wrap_width).subsequent_indent("  ".into()),
        );
        let mut wrapped_body = Vec::new();
        push_owned_lines(&wrapped, &mut wrapped_body);
        lines.extend(plain_hyperlink_lines(wrapped_body));

        for &(label, url) in self.actions {
            let source = crate::terminal_hyperlinks::annotate_web_urls_in_line(
                vec![
                    format!("  {label}: ").dim(),
                    url.fg(accent_color()).underlined(),
                ]
                .into(),
            );
            let wrapped = crate::wrapping::word_wrap_line(
                &source.line,
                RtOptions::new(wrap_width).subsequent_indent("  ".into()),
            );
            let mut wrapped_links = Vec::new();
            push_owned_lines(&wrapped, &mut wrapped_links);
            lines.extend(crate::terminal_hyperlinks::remap_wrapped_line(
                &source,
                wrapped_links,
            ));
        }
        lines
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        let mut lines = vec![Line::from(self.title), Line::from(self.message())];
        lines.extend(
            self.actions
                .iter()
                .map(|(label, target)| Line::from(format!("{label}: {target}"))),
        );
        lines
    }

    fn transcript_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        self.display_hyperlink_lines(width)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct DeprecationNoticeCell {
    summary: String,
    details: Option<String>,
}

pub(crate) fn new_deprecation_notice(
    summary: String,
    details: Option<String>,
) -> DeprecationNoticeCell {
    DeprecationNoticeCell { summary, details }
}

impl HistoryCell for DeprecationNoticeCell {
    fn warning_entries(&self) -> Vec<WarningEntry> {
        vec![WarningEntry {
            id: WarningId::Message(self.summary.clone()),
            source: "弃用".into(),
            details: self
                .raw_lines()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        }]
    }

    fn live_raw_lines(&self) -> Vec<Line<'static>> {
        Vec::new()
    }

    fn display_lines(&self, _width: u16) -> Vec<Line<'static>> {
        Vec::new()
    }

    fn warning_keys(&self) -> Vec<WarningKey<'_>> {
        vec![WarningKey::Message(&self.summary)]
    }

    fn transcript_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines: Vec<Line<'static>> = Vec::new();
        lines.push(vec!["⚠ ".red().bold(), self.summary.clone().red()].into());

        let wrap_width = width.saturating_sub(4).max(1) as usize;

        if let Some(details) = &self.details {
            let detail_line = Line::from(details.clone().dim());
            let wrapped = adaptive_wrap_line(&detail_line, RtOptions::new(wrap_width));
            push_owned_lines(&wrapped, &mut lines);
        }

        lines
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        let mut lines = vec![Line::from(self.summary.clone())];
        if let Some(details) = &self.details {
            lines.extend(raw_lines_from_source(details));
        }
        lines
    }
}
pub(crate) fn new_info_event(message: String, hint: Option<String>) -> PlainHistoryCell {
    let mut line = vec!["• ".dim(), message.into()];
    if let Some(hint) = hint {
        line.push(" ".into());
        line.push(hint.dark_gray());
    }
    let lines: Vec<Line<'static>> = vec![line.into()];
    PlainHistoryCell { lines }
}

#[derive(Debug)]
pub(crate) struct InterruptionNotice(pub(crate) Option<String>);

impl HistoryCell for InterruptionNotice {
    fn display_lines(&self, _width: u16) -> Vec<Line<'static>> {
        vec![
            Line::from("■ 对话已中断 - 出问题了？用 /feedback 反馈")
                .style(crate::style::secondary_text_style()),
        ]
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        plain_lines(self.display_lines(/*width*/ u16::MAX))
    }
}

pub(crate) fn new_error_event(message: String) -> PlainHistoryCell {
    // Use a hair space (U+200A) to create a subtle, near-invisible separation
    // before the text. VS16 is intentionally omitted to keep spacing tighter
    // in terminals like Ghostty.
    let lines: Vec<Line<'static>> = vec![vec![format!("■ {message}").red()].into()];
    PlainHistoryCell { lines }
}

#[derive(Debug)]
pub(crate) struct ThreadRecapLoadingCell {
    start_time: Instant,
    animations_enabled: bool,
}

impl ThreadRecapLoadingCell {
    pub(crate) fn new(animations_enabled: bool) -> Self {
        Self {
            start_time: Instant::now(),
            animations_enabled,
        }
    }
}

impl HistoryCell for ThreadRecapLoadingCell {
    fn display_lines(&self, _width: u16) -> Vec<Line<'static>> {
        vec![
            vec![
                activity_indicator(
                    Some(self.start_time),
                    MotionMode::from_animations_enabled(self.animations_enabled),
                    ReducedMotionIndicator::StaticBullet,
                )
                .unwrap_or_else(|| "•".dim()),
                " ".into(),
                "正在生成对话回顾".bold(),
                "…".dim(),
            ]
            .into(),
        ]
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        vec![Line::from("正在生成对话回顾...")]
    }

    fn transcript_animation_tick(&self) -> Option<u64> {
        if !self.animations_enabled {
            return None;
        }

        Some((self.start_time.elapsed().as_millis() / 50) as u64)
    }
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug)]
pub(crate) struct ThreadRecapHistoryCell {
    recap: String,
    next_action: Option<String>,
}

#[cfg_attr(not(test), allow(dead_code))]
impl ThreadRecapHistoryCell {
    pub(crate) fn new(recap: String) -> Self {
        Self {
            recap,
            next_action: None,
        }
    }

    pub(crate) fn with_next_action(mut self, next_action: Option<String>) -> Self {
        self.next_action = next_action;
        self
    }
}

impl HistoryCell for ThreadRecapHistoryCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        visible_lines(self.display_hyperlink_lines(width))
    }

    fn display_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        if width == 0 {
            return Vec::new();
        }

        let wrap_width = usize::from(width.saturating_sub(/*rhs*/ 2).max(/*other*/ 1));
        let mut body = raw_lines_from_source(&self.recap);
        if let Some(action) = &self.next_action {
            body.extend(prefix_lines(
                raw_lines_from_source(action),
                "下一步：".bold().fg(accent_color()),
                "".into(),
            ));
        }
        let mut body = body.into_iter().map(Line::italic).collect::<Vec<_>>();
        let prefix = Line::from(vec!["  ".into(), "↳ ".dim(), "回顾：".bold()]).italic();
        let mut options = if wrap_width <= prefix.width() {
            // Keep the text readable when the terminal cannot fit the hanging indent.
            body.insert(
                /*index*/ 0,
                Line::from(vec!["↳ ".dim(), "回顾：".bold()]).italic(),
            );
            RtOptions::new(wrap_width)
        } else {
            RtOptions::new(wrap_width)
                .subsequent_indent(" ".repeat(prefix.width()).into())
                .initial_indent(prefix)
        };
        let mut lines = Vec::new();
        for line in body {
            let line = HyperlinkLine::new(line);
            let mut wrapped = remap_source_wrapped_line(
                &line,
                adaptive_wrap_line_to_width(&line.line, options.clone()),
            );
            for source in wrapped.iter_mut().filter_map(|line| line.source.as_mut()) {
                source.wrap_policy = LineWrapPolicy::UrlAware;
                source.continuation_indent = options.subsequent_indent.clone();
                source.right_reserve = 2;
            }
            lines.extend(wrapped);
            options.initial_indent = options.subsequent_indent.clone();
        }
        for line in &mut lines {
            let style = line.line.style.dim();
            *line = std::mem::take(line).style(style);
        }
        lines
    }

    fn transcript_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        self.display_hyperlink_lines(width)
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        let mut lines = vec![Line::from(RECAP_HEADING)];
        lines.extend(raw_lines_from_source(&self.recap));
        if let Some(action) = &self.next_action {
            lines.extend(raw_lines_from_source(&format!("下一步：{action}")));
        }
        lines
    }
}
