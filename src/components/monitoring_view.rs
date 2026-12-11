// SPDX-FileCopyrightText: 2024 PDM Authors
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::app::App;
use crate::theme;
use ratatui::{
    prelude::*,
    widgets::{Block, Borders, Paragraph, Wrap},
};

#[derive(Debug, Clone)]
pub struct MonitoringView;

impl MonitoringView {
    pub fn render(f: &mut Frame, app: &App, area: Rect) {
        let message_height = if app.monitoring_service_message.is_some() {
            Constraint::Length(3)
        } else {
            Constraint::Length(0)
        };
        let panels = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(6), Constraint::Min(6), message_height])
            .split(area);

        f.render_widget(
            Self::service_panel(
                "Prometheus",
                "[p] Start    [o] Stop    [u] Restart",
                &app.prometheus_service_status,
            ),
            panels[0],
        );
        f.render_widget(
            Self::service_panel(
                "Grafana",
                "[g] Start    [h] Stop    [j] Restart",
                &app.grafana_service_status,
            ),
            panels[1],
        );
        if let Some(message) = &app.monitoring_service_message {
            let style = if message.contains("failed") {
                theme::ERROR
            } else if message.contains("successfully") {
                theme::SUCCESS
            } else {
                theme::MUTED
            };
            f.render_widget(
                Paragraph::new(Span::styled(message.as_str(), style))
                    .block(Block::default().borders(Borders::ALL).title(" Operation "))
                    .wrap(Wrap { trim: true }),
                panels[2],
            );
        }
    }

    fn service_panel(
        name: &'static str,
        shortcuts: &'static str,
        status: &Option<Result<String, String>>,
    ) -> Paragraph<'static> {
        let (label, style) = match status {
            Some(Ok(status)) if status.eq_ignore_ascii_case("active") => ("Active", theme::SUCCESS),
            Some(Ok(status)) if status.eq_ignore_ascii_case("inactive") => {
                ("Inactive", theme::MUTED)
            }
            Some(Ok(status)) if status.eq_ignore_ascii_case("failed") => ("Failed", theme::ERROR),
            _ => ("Unknown", theme::WARNING),
        };
        let mut lines = vec![Line::from(vec![
            Span::raw("Status: "),
            Span::styled(label, style),
        ])];
        if let Some(Err(error)) = status {
            lines.push(Line::from(Span::styled(
                format!("Status query failed: {error}"),
                theme::WARNING,
            )));
        }
        lines.push(Line::from(shortcuts));

        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {name} ")),
            )
            .wrap(Wrap { trim: true })
    }
}

impl Default for MonitoringView {
    fn default() -> Self {
        Self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn render_view(app: &App) -> String {
        let backend = TestBackend::new(100, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| MonitoringView::render(frame, app, frame.area()))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn render_shows_active_and_inactive_service_panels_with_shortcuts() {
        let mut app = App::new();
        app.prometheus_service_status = Some(Ok("active".to_string()));
        app.grafana_service_status = Some(Ok("inactive".to_string()));

        let output = render_view(&app);

        assert!(output.contains("Prometheus"));
        assert!(output.contains("Status: Active"));
        assert!(output.contains("[p] Start    [o] Stop    [u] Restart"));
        assert!(output.contains("Grafana"));
        assert!(output.contains("Status: Inactive"));
        assert!(output.contains("[g] Start    [h] Stop    [j] Restart"));
    }

    #[test]
    fn render_shows_failed_unknown_and_status_query_errors() {
        let mut app = App::new();
        app.prometheus_service_status = Some(Ok("failed".to_string()));
        app.grafana_service_status = Some(Err("systemctl unavailable".to_string()));

        let output = render_view(&app);

        assert!(output.contains("Status: Failed"));
        assert!(output.contains("Status: Unknown"));
        assert!(output.contains("Status query failed: systemctl unavailable"));
    }

    #[test]
    fn render_shows_success_and_error_feedback() {
        let mut app = App::new();
        app.monitoring_service_message = Some("Prometheus started successfully".to_string());

        let success_output = render_view(&app);
        assert!(success_output.contains("Prometheus started successfully"));

        app.monitoring_service_message =
            Some("Grafana restart failed: permission denied".to_string());
        let error_output = render_view(&app);
        assert!(error_output.contains("Grafana restart failed: permission denied"));
    }
}
