// Log through `log_line!`: `eprintln!` panics once the launching terminal is closed.
#![warn(clippy::print_stderr, clippy::print_stdout)]
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use rushes::ai_edit::PipelineService;
use rushes::publish::{PublishAssistant, YoutubeService};
use rushes::shell::{self, InstanceLock, StartupProblem, Workspace};
use rushes::state::AppState;
use rushes::update::UpdateService;
use rushes_core::Store;
use rushes_core::settings::{data_dir, database_path, legacy_data_dir};

fn main() {
    shell::extend_tool_path();
    if let Some(code) = serve_edit_tools() {
        std::process::exit(code);
    }
    let data_dir = data_dir();
    let started = start(&data_dir);

    gpui_kit::application().with_assets(rushes::ui::Assets).run(move |cx| {
        gpui_kit::init(cx);
        shell::register_fonts(cx);
        shell::init(cx);
        match started {
            Ok((lock, state)) => {
                cx.set_global(lock);
                open_workspace(state, cx);
            }
            Err(problem) => {
                shell::apply_theme(Default::default(), None, cx);
                shell::open_startup_notice(problem, data_dir, cx);
            }
        }
    });
}

fn serve_edit_tools() -> Option<i32> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if args.first().and_then(|arg| arg.to_str()) != Some(rushes::ai_edit::EDIT_TOOLS_COMMAND) {
        return None;
    }
    let footage = args.windows(2).find(|p| p[0] == "--footage").map(|p| std::path::PathBuf::from(&p[1]))?;
    match rushes_edit::mcp::serve(&footage, std::io::stdin().lock(), std::io::stdout()) {
        Ok(()) => Some(0),
        Err(_) => Some(1),
    }
}

fn start(data_dir: &std::path::Path) -> Result<(InstanceLock, AppState), StartupProblem> {
    shell::adopt_legacy_data(legacy_data_dir().as_deref(), data_dir)?;
    let lock = InstanceLock::acquire(data_dir)?;
    let store = Store::open(database_path()).map_err(StartupProblem::Database)?;
    let state = AppState::new(store).map_err(StartupProblem::Database)?;
    Ok((lock, state))
}

fn open_workspace(state: AppState, cx: &mut App) {
    let theme = state.settings().theme;
    let state = cx.new(|_| state);
    AppState::set_global(state.clone(), cx);
    YoutubeService::init(state.clone(), cx);
    PipelineService::init(state.clone(), cx);
    PublishAssistant::init(state.clone(), cx);
    UpdateService::init(state.clone(), cx);
    shell::apply_theme(theme, None, cx);
    shell::on_termination_signal(cx, |cx| cx.quit());

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(900.)), cx))),
        window_min_size: Some(size(px(960.), px(600.))),
        titlebar: Some(TitlebarOptions { title: Some("Rushes".into()), ..TitleBar::title_bar_options() }),
        app_id: Some("rushes".into()),
        #[cfg(target_os = "linux")]
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    let opened = gpui_kit::open_window(options, cx, |window, cx| {
        window.set_window_title("Rushes");
        shell::apply_theme(theme, Some(window), cx);
        let workspace = cx.new(|cx| Workspace::new(state, window, cx));
        window.on_window_should_close(cx, {
            let workspace = workspace.downgrade();
            move |_, cx| {
                _ = workspace.update(cx, |w, cx| w.flush_pending_saves(cx));
                cx.quit();
                true
            }
        });
        let focus = workspace.focus_handle(cx);
        window.defer(cx, move |window, cx| {
            if window.focused(cx).is_none() {
                focus.focus(window, cx);
            }
        });
        workspace
    });
    if let Err(error) = opened {
        rushes::log_line!("rushes: cannot open the main window: {error}");
        cx.quit();
    }
}
