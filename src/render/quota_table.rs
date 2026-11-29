use crate::domain::{
    ProviderQuota, ProviderQuotaSummary, PulseConfig, QuotaFreshness, QuotaStyle, QuotaWindow,
    TerminalCaps, format_quota_percent, format_reset_countdown, format_unchanged_age, format_usd,
    has_displayable_provider_quota, is_openai_provider_key, is_quota_window_expired,
    is_quota_window_recently_expired, pick_critical_window, pick_recently_expired_window,
    should_show_quota_stale_hint,
};

use super::context_bar::{Glyphs, ProgressBarStyle, create_progress_bar};
use super::i18n::{LanguageText, RESET, ThemePalette};
use super::width::{
    ansi_display_width, display_width, sanitize_terminal_text, truncate_and_pad,
    truncate_ansi_to_display_width,
};

fn quota_pct_color(pct: u8, warn_thresh: f64, crit_thresh: f64, palette: &ThemePalette) -> &str {
    let pct_f = pct as f64;
    let crit_limit = 100.0 - crit_thresh * 100.0;
    let warn_limit = 100.0 - warn_thresh * 100.0;
    if pct_f <= crit_limit {
        palette.critical
    } else if pct_f <= warn_limit {
        palette.warning
    } else {
        palette.primary
    }
}

fn format_provider_display_label(raw_key: &str) -> String {
    let lower = raw_key.trim().to_ascii_lowercase();
    match lower.as_str() {
        "google" => "Google".to_string(),
        "claude" => "Claude".to_string(),
        "argon" => "Argon".to_string(),
        _ => {
            let cleaned = sanitize_terminal_text(raw_key, 16);
            let trimmed = cleaned.trim();
            if trimmed.is_empty() {
                return "Other".to_string();
            }
            let mut chars = trimmed.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => "Other".to_string(),
            }
        }
    }
}

fn format_weekly_window_label(provider_label: &str) -> String {
    let full = format!("{provider_label} week");
    if display_width(&full) > 11 {
        format!("{provider_label} 7d")
    } else {
        full
    }
}

#[derive(Debug, Clone, Copy)]
enum TableWindowState<'a> {
    Active(&'a QuotaWindow),
    RecentlyExpired(&'a QuotaWindow),
    Missing,
}

fn resolve_table_window_state(
    win: Option<&QuotaWindow>,
    observed_at_ms: i64,
) -> TableWindowState<'_> {
    let Some(w) = win else {
        return TableWindowState::Missing;
    };
    if !is_quota_window_expired(w, observed_at_ms) {
        TableWindowState::Active(w)
    } else if is_quota_window_recently_expired(w, observed_at_ms) {
        TableWindowState::RecentlyExpired(w)
    } else {
        TableWindowState::Missing
    }
}

fn render_window_item(
    label: &str,
    state: TableWindowState<'_>,
    observed_at_ms: i64,
    warn_thresh: f64,
    crit_thresh: f64,
    palette: &ThemePalette,
    glyph: &Glyphs,
) -> String {
    let name_part = truncate_and_pad(label, 11);
    let colored_name = format!("{}{name_part}{RESET}", palette.cyan);

    match state {
        TableWindowState::Missing => {
            let empty_bar = format!("{}[{}]{RESET}", palette.secondary, glyph.empty.repeat(6));
            let missing_pct = format!("{}  --{RESET}", palette.secondary);
            let missing_time = format!("{}      {RESET}", palette.secondary);
            format!("{colored_name} {empty_bar} {missing_pct} {missing_time}")
        }
        TableWindowState::RecentlyExpired(w) => {
            let pct = format_quota_percent(w.remaining_fraction);
            let completed = ((pct as f64 / 100.0) * 6.0).round().clamp(0.0, 6.0) as usize;
            let remaining = 6usize.saturating_sub(completed);
            let bar_part = format!(
                "{}[{}{}]{RESET}",
                palette.secondary,
                glyph.bar.repeat(completed),
                glyph.empty.repeat(remaining)
            );
            let colored_pct = format!("{}{pct:>3}%{RESET}", palette.secondary);
            let colored_time = format!("{}{:<6}{RESET}", palette.secondary, "~now");
            format!("{colored_name} {bar_part} {colored_pct} {colored_time}")
        }
        TableWindowState::Active(w) => {
            let pct = format_quota_percent(w.remaining_fraction);
            let pct_color = quota_pct_color(pct, warn_thresh, crit_thresh, palette);
            let bar_part = create_progress_bar(
                pct as f64,
                &ProgressBarStyle {
                    default_color: palette.primary,
                    width: 6,
                    is_usage: false,
                    warn_thresh,
                    crit_thresh,
                    palette,
                    glyph,
                },
            );
            let pct_str = format!("{pct:>3}%");
            let colored_pct = format!("{pct_color}{pct_str}{RESET}");

            let raw_time =
                format_reset_countdown(w.reset_time_ms, observed_at_ms).unwrap_or_default();
            let time_part = format!("{raw_time:<6}");
            let colored_time = format!("{}{time_part}{RESET}", palette.secondary);

            format!("{colored_name} {bar_part} {colored_pct} {colored_time}")
        }
    }
}

fn format_table_stale_hint(
    freshness: &QuotaFreshness,
    observed_at_ms: i64,
    unicode: bool,
    text: &LanguageText,
    palette: &ThemePalette,
) -> Option<String> {
    if !should_show_quota_stale_hint(freshness, observed_at_ms) {
        return None;
    }
    let age = format_unchanged_age(observed_at_ms.saturating_sub(freshness.changed_at_ms));
    let spend = format_usd(freshness.spend_since_change_usd);
    let sep = if unicode { " · " } else { " | " };
    let msg = if text.is_zh {
        let (lp, rp) = if unicode { ("（", "）") } else { ("(", ")") };
        match age {
            Some(a) => format!("配额 {a} 未变{sep}期间已消费 +{spend}{lp}待宿主刷新{rp}"),
            None => format!("配额未变{sep}期间已消费 +{spend}{lp}待宿主刷新{rp}"),
        }
    } else {
        match age {
            Some(a) => format!("Quota unchanged {a}{sep}+{spend} since (pending refresh)"),
            None => format!("Quota unchanged{sep}+{spend} since (pending refresh)"),
        }
    };
    Some(format!("  {}{msg}{RESET}", palette.secondary))
}

fn format_compact_stale_suffix(
    freshness: &QuotaFreshness,
    observed_at_ms: i64,
    text: &LanguageText,
    palette: &ThemePalette,
) -> Option<String> {
    if !should_show_quota_stale_hint(freshness, observed_at_ms) {
        return None;
    }
    let age = format_unchanged_age(observed_at_ms.saturating_sub(freshness.changed_at_ms));
    let spend = format_usd(freshness.spend_since_change_usd);
    let inner = if text.is_zh {
        match age {
            Some(a) => format!("{a}未变 +{spend}"),
            None => format!("未变 +{spend}"),
        }
    } else {
        match age {
            Some(a) => format!("unchanged {a}, +{spend}"),
            None => format!("unchanged, +{spend}"),
        }
    };
    Some(format!("  {}({inner}){RESET}", palette.secondary))
}

#[allow(clippy::too_many_arguments)]
fn render_provider_quota_table(
    summary: &ProviderQuotaSummary,
    freshness: Option<&QuotaFreshness>,
    observed_at_ms: i64,
    config: &PulseConfig,
    term: &TerminalCaps,
    text: &LanguageText,
    palette: &ThemePalette,
    glyph: &Glyphs,
) -> String {
    let warn_thresh = config.thresholds.warning;
    let crit_thresh = config.thresholds.critical;
    let explicit_cols = term.columns.filter(|&c| c > 0).map(|c| c as usize);

    let g5 = render_window_item(
        "Google 5h",
        resolve_table_window_state(summary.google.five_hour.as_ref(), observed_at_ms),
        observed_at_ms,
        warn_thresh,
        crit_thresh,
        palette,
        glyph,
    );
    let gw = render_window_item(
        "Google week",
        resolve_table_window_state(summary.google.weekly.as_ref(), observed_at_ms),
        observed_at_ms,
        warn_thresh,
        crit_thresh,
        palette,
        glyph,
    );
    let c5 = render_window_item(
        "Claude 5h",
        resolve_table_window_state(summary.claude.five_hour.as_ref(), observed_at_ms),
        observed_at_ms,
        warn_thresh,
        crit_thresh,
        palette,
        glyph,
    );
    let cw = render_window_item(
        "Claude week",
        resolve_table_window_state(summary.claude.weekly.as_ref(), observed_at_ms),
        observed_at_ms,
        warn_thresh,
        crit_thresh,
        palette,
        glyph,
    );

    let mut rows = vec![
        format!("  {g5} {}{}{RESET} {c5}", palette.secondary, glyph.vbar),
        format!("  {gw} {}{}{RESET} {cw}", palette.secondary, glyph.vbar),
    ];

    let mut extra_providers: Vec<(String, &ProviderQuota)> =
        vec![("Argon".to_string(), &summary.argon)];
    for extra in &summary.extras {
        if is_openai_provider_key(&extra.key) {
            continue;
        }
        let label = format_provider_display_label(&extra.key);
        if label.eq_ignore_ascii_case("Google")
            || label.eq_ignore_ascii_case("Claude")
            || label.eq_ignore_ascii_case("Argon")
            || is_openai_provider_key(&label)
        {
            continue;
        }
        extra_providers.push((label, &extra.quota));
    }

    for (label, pq) in extra_providers {
        let five_state = resolve_table_window_state(pq.five_hour.as_ref(), observed_at_ms);
        let week_state = resolve_table_window_state(pq.weekly.as_ref(), observed_at_ms);
        match (five_state, week_state) {
            (TableWindowState::Missing, TableWindowState::Missing) => {}
            (TableWindowState::Missing, week) => {
                let ww = render_window_item(
                    &format_weekly_window_label(&label),
                    week,
                    observed_at_ms,
                    warn_thresh,
                    crit_thresh,
                    palette,
                    glyph,
                );
                rows.push(format!("  {ww}"));
            }
            (five, TableWindowState::Missing) => {
                let w5 = render_window_item(
                    &format!("{label} 5h"),
                    five,
                    observed_at_ms,
                    warn_thresh,
                    crit_thresh,
                    palette,
                    glyph,
                );
                rows.push(format!("  {w5}"));
            }
            (five, week) => {
                let w5 = render_window_item(
                    &format!("{label} 5h"),
                    five,
                    observed_at_ms,
                    warn_thresh,
                    crit_thresh,
                    palette,
                    glyph,
                );
                let ww = render_window_item(
                    &format_weekly_window_label(&label),
                    week,
                    observed_at_ms,
                    warn_thresh,
                    crit_thresh,
                    palette,
                    glyph,
                );
                rows.push(format!(
                    "  {w5} {}{}{RESET} {ww}",
                    palette.secondary, glyph.vbar
                ));
            }
        }
    }

    let plain_row_width = ansi_display_width(&rows[0]).saturating_sub(2);
    if let Some(f) = freshness
        && let Some(hint_line) =
            format_table_stale_hint(f, observed_at_ms, term.unicode, text, palette)
    {
        rows.push(hint_line);
    }
    let base_divider_width = plain_row_width.max(67);
    let (final_rows, divider_indent, divider_width) = match explicit_cols {
        Some(cols) if cols < 2 + base_divider_width => {
            let clipped = rows
                .into_iter()
                .map(|r| {
                    if ansi_display_width(&r) > cols {
                        truncate_ansi_to_display_width(&r, cols, glyph.ellipsis)
                    } else {
                        r
                    }
                })
                .collect();
            if cols <= 2 {
                (clipped, "", cols)
            } else {
                let div_w = base_divider_width.min(cols - 2);
                (clipped, "  ", div_w)
            }
        }
        _ => (rows, "  ", base_divider_width),
    };

    let divider_line = format!(
        "{divider_indent}{}{}{RESET}",
        palette.secondary,
        glyph.hbar.repeat(divider_width)
    );
    format!("{divider_line}\n{}", final_rows.join("\n"))
}

#[allow(clippy::too_many_arguments)]
fn render_compact_quota_line(
    summary: &ProviderQuotaSummary,
    freshness: Option<&QuotaFreshness>,
    observed_at_ms: i64,
    config: &PulseConfig,
    term: &TerminalCaps,
    text: &LanguageText,
    palette: &ThemePalette,
    glyph: &Glyphs,
    divider: &str,
) -> Option<String> {
    let warn_thresh = config.thresholds.warning;
    let crit_thresh = config.thresholds.critical;

    let mut providers: Vec<(String, &ProviderQuota)> = vec![
        ("Google".to_string(), &summary.google),
        ("Claude".to_string(), &summary.claude),
        ("Argon".to_string(), &summary.argon),
    ];
    for extra in &summary.extras {
        if is_openai_provider_key(&extra.key) {
            continue;
        }
        let label = format_provider_display_label(&extra.key);
        if label.eq_ignore_ascii_case("Google")
            || label.eq_ignore_ascii_case("Claude")
            || label.eq_ignore_ascii_case("Argon")
            || is_openai_provider_key(&label)
        {
            continue;
        }
        providers.push((label, &extra.quota));
    }

    let mut segments: Vec<String> = Vec::new();
    for (label, pq) in providers {
        if let Some(critical) = pick_critical_window(pq, observed_at_ms) {
            let pct = format_quota_percent(critical.window.remaining_fraction);
            let pct_color = quota_pct_color(pct, warn_thresh, crit_thresh, palette);
            segments.push(format!(
                "{}{label}:{RESET} {pct_color}{pct}%{RESET}",
                palette.secondary
            ));
        } else if let Some(pending) = pick_recently_expired_window(pq, observed_at_ms) {
            let pct = format_quota_percent(pending.window.remaining_fraction);
            segments.push(format!("{}{label}: {pct}% ~now{RESET}", palette.secondary));
        }
    }

    if segments.is_empty() {
        return None;
    }

    let mut line = segments.join(divider);
    if let Some(f) = freshness
        && let Some(suffix) = format_compact_stale_suffix(f, observed_at_ms, text, palette)
    {
        line.push_str(&suffix);
    }
    if let Some(cols) = term.columns.filter(|&c| c > 0).map(|c| c as usize)
        && ansi_display_width(&line) > cols
    {
        line = truncate_ansi_to_display_width(&line, cols, glyph.ellipsis);
    }
    Some(line)
}

/// Pure function rendering the quota table or compact summary line according to `QuotaStyle`.
pub(super) fn render_quota_section(
    snapshot: &crate::domain::PulseSnapshot,
    config: &PulseConfig,
    term: &TerminalCaps,
    text: &LanguageText,
    palette: &ThemePalette,
    glyph: &Glyphs,
    divider: &str,
) -> Option<String> {
    if config.display.quota_style == QuotaStyle::None {
        return None;
    }
    let summary = snapshot.quota.as_ref()?;
    if !has_displayable_provider_quota(summary, snapshot.observed_at_ms) {
        return None;
    }

    match config.display.quota_style {
        QuotaStyle::None => None,
        QuotaStyle::Compact => render_compact_quota_line(
            summary,
            snapshot.quota_freshness.as_ref(),
            snapshot.observed_at_ms,
            config,
            term,
            text,
            palette,
            glyph,
            divider,
        ),
        QuotaStyle::Table => Some(render_provider_quota_table(
            summary,
            snapshot.quota_freshness.as_ref(),
            snapshot.observed_at_ms,
            config,
            term,
            text,
            palette,
            glyph,
        )),
    }
}
