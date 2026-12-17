//! Floret desktop application entry point.

// GPUI's derive macros and `actions!` expand to `gpui::...` paths. Aliasing the
// Kit as `gpui` makes those paths resolve through the facade whichever GPUI
// backend gpui-kit is built on, so the app never depends on GPUI directly.
extern crate gpui_kit as gpui;

mod cli;

use std::process::ExitCode;

use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, TitleBar, v_flex};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Render, Styled as _,
    TaskExt as _, Window, WindowBounds, WindowOptions, div, px, size,
};

const WELCOME_MARKDOWN: &str = "\
# Welcome to Floret

Markdown sticky notes and desktop tiles.

- [x] Workspace scaffold
- [ ] Notes, tiles, tray and hotkeys
";

fn main() -> ExitCode {
    let command = match cli::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(err) => {
            cli::print_stderr(&format!("floret: {err}\n\n{}", cli::help_text()));
            return ExitCode::from(2);
        }
    };

    match command {
        cli::Command::PrintVersion => cli::print_stdout(&cli::version_text()),
        cli::Command::PrintHelp => cli::print_stdout(&cli::help_text()),
        cli::Command::Run => {
            if let Err(err) = run() {
                cli::print_stderr(&format!("floret: {err:#}"));
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

fn run() -> anyhow::Result<()> {
    init_tracing()?;
    tracing::info!(
        version = floret_core::VERSION,
        os = ?floret_platform::Os::current(),
        "starting {}",
        floret_core::APP_NAME,
    );

    gpui_kit::application()
        // Bundled icons; without them gpui-component icons render blank.
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);

            // Until the tray owns the app lifecycle, closing the last window quits.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(480.), px(400.)),
                    cx,
                ))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| FloretShell))
                .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}

fn init_tracing() -> anyhow::Result<()> {
    use std::io::IsTerminal as _;

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // Diagnostics belong on stderr; stdout is reserved for explicit CLI output.
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .try_init()
        .map_err(|err| anyhow::anyhow!(err))
}

/// Placeholder shell window proving the GPUI + gpui-kit stack renders.
struct FloretShell;

impl Render for FloretShell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(TitleBar::new().child(floret_core::APP_NAME))
            .child(
                div()
                    .flex_1()
                    .p_4()
                    .child(TextView::markdown("welcome", WELCOME_MARKDOWN)),
            )
    }
}
