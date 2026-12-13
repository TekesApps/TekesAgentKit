//! Topology A (Agent-First Workbench) desktop `AppWindow` assembly, supporting:
//! - Deterministic SEP + WSE fixture mode (`--offscreen`, `--theme light|dark`, `--swap-focus`)
//! - Live `KernelConnector` + confined `ReadOnlyFsWorkspaceEndpoint` (`--endpoint-config <json>`)
//! - macOS native AppKit/IME selftest (`--native-selftest` -> prints `SELFTEST_OK`)

use crate::live_kernel::{LiveKernelOptions, LiveKernelProcess};
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tekes_agent_apphost::{
    AgentRunContainer, ArtifactViewerContainer, ChildRunContainer, SessionSidebarContainer,
    SharedAgentWorkbench, SideChatContainer, SummaryContainer, WorkspaceChangesContainer,
    WorkspaceFilesContainer, build_agent_settings_owner,
};
use tekes_agent_contract::{EndpointConnector, SessionAddress, WorkspaceServiceEndpoint};
use tekes_agent_endpoint_kernel::KernelConnector;
use tekes_agent_presentation::{RunController, RunScope, ThreadPreferences};
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{
    DEFAULT_MAIN_SESSION_ID, DeterministicWorkspaceEndpoint, FixtureSessionEndpoint,
    HarnessSettingsBinding, ReadOnlyFsWorkspaceEndpoint, RunWorkbenchBinding,
    SidebarWorkbenchBinding, UiWakeNotifier, WorkspaceBinding,
};
use tekes_ui_app_host::{
    AppWindow, Container, ContainerToolbarHost, NavigationOptions, OthersOptions, OthersTab,
    PresentationOptions, PresentationState, navigation,
};
use tekes_ui_render::Renderer;
use tekes_ui_tokens::Theme;

#[derive(Clone, Debug)]
pub struct EndpointJsonConfig {
    pub endpoint_id: String,
    pub url: String,
    pub bearer: String,
    pub sessions: Vec<String>,
    pub cwd: PathBuf,
}

impl EndpointJsonConfig {
    pub fn from_file(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed reading endpoint config {}", path.display()))?;
        let val: serde_json::Value = serde_json::from_str(&raw)?;
        let endpoint_id = val["endpointId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("native-ui")
            .to_owned();
        let url = val["url"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("endpoint-config missing non-empty `url`")?
            .to_owned();
        let bearer = if let Some(direct) = val["bearer"].as_str().filter(|s| !s.is_empty()) {
            direct.to_owned()
        } else if let Some(env_key) = val["bearerEnv"].as_str().filter(|s| !s.is_empty()) {
            std::env::var(env_key).with_context(|| format!("missing bearer env var `{env_key}`"))?
        } else {
            bail!("endpoint-config requires either `bearer` or `bearerEnv`");
        };
        let sessions = val["sessions"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let cwd = val["cwd"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        Ok(Self {
            endpoint_id,
            url,
            bearer,
            sessions,
            cwd,
        })
    }
}

#[derive(Clone, Debug)]
pub struct TopologyALaunchOptions {
    pub theme: Theme,
    pub swap_focus: bool,
    pub showcase: bool,
    pub component: Option<String>,
    pub offscreen: Option<PathBuf>,
    pub endpoint_config: Option<PathBuf>,
    pub live_kernel: bool,
    pub cwd: Option<PathBuf>,
    pub kernel_data_root: Option<PathBuf>,
    pub kernel_bin_dir: Option<PathBuf>,
    pub settings_path: Option<PathBuf>,
    pub credential_env: Option<String>,
    pub native_selftest: bool,
    pub data_dir: Option<PathBuf>,
}

impl Default for TopologyALaunchOptions {
    fn default() -> Self {
        Self {
            theme: Theme::LIGHT,
            swap_focus: false,
            showcase: false,
            component: None,
            offscreen: None,
            endpoint_config: None,
            live_kernel: false,
            cwd: None,
            kernel_data_root: None,
            kernel_bin_dir: None,
            settings_path: None,
            credential_env: None,
            native_selftest: false,
            data_dir: None,
        }
    }
}

impl TopologyALaunchOptions {
    pub fn parse_args(args: &[String]) -> Result<Self> {
        let mut opts = Self::default();
        let mut idx = 1;
        while idx < args.len() {
            match args[idx].as_str() {
                "--offscreen" => {
                    idx += 1;
                    let path = args.get(idx).context("--offscreen expects a PNG path")?;
                    opts.offscreen = Some(PathBuf::from(path));
                }
                "--theme" => {
                    idx += 1;
                    let theme_str = args.get(idx).context("--theme expects light|dark")?;
                    opts.theme = match theme_str.as_str() {
                        "light" => Theme::LIGHT,
                        "dark" => Theme::DARK,
                        other => bail!("unsupported --theme value: {other}"),
                    };
                }
                "--swap-focus" => {
                    opts.swap_focus = true;
                }
                "--showcase" => {
                    opts.showcase = true;
                }
                "--component" => {
                    idx += 1;
                    let name = args
                        .get(idx)
                        .context("--component expects a component name")?;
                    crate::showcase::ShowcaseComponent::from_name(name)?;
                    opts.component = Some(name.clone());
                }
                "--endpoint-config" => {
                    idx += 1;
                    let path = args
                        .get(idx)
                        .context("--endpoint-config expects a JSON path")?;
                    opts.endpoint_config = Some(PathBuf::from(path));
                }
                "--live-kernel" => {
                    opts.live_kernel = true;
                }
                "--cwd" => {
                    idx += 1;
                    let path = args.get(idx).context("--cwd expects a directory path")?;
                    opts.cwd = Some(PathBuf::from(path));
                }
                "--kernel-data-root" => {
                    idx += 1;
                    let path = args
                        .get(idx)
                        .context("--kernel-data-root expects a directory path")?;
                    opts.kernel_data_root = Some(PathBuf::from(path));
                }
                "--kernel-bin-dir" => {
                    idx += 1;
                    let path = args
                        .get(idx)
                        .context("--kernel-bin-dir expects a directory path")?;
                    opts.kernel_bin_dir = Some(PathBuf::from(path));
                }
                "--settings" => {
                    idx += 1;
                    let path = args.get(idx).context("--settings expects a JSON path")?;
                    opts.settings_path = Some(PathBuf::from(path));
                }
                "--credential-env" => {
                    idx += 1;
                    let var_name = args
                        .get(idx)
                        .context("--credential-env expects an env var name")?;
                    opts.credential_env = Some(var_name.clone());
                }
                "--native-selftest" => {
                    opts.native_selftest = true;
                }
                psn if psn.starts_with("-psn_") => {}
                unknown => {
                    bail!("unknown demo flag `{unknown}`");
                }
            }
            idx += 1;
        }
        Ok(opts)
    }
}

pub struct TopologyARuntime {
    pub executor: Arc<tokio::runtime::Runtime>,
    pub runtime: Arc<SessionRuntime>,
    pub run_binding: Arc<RunWorkbenchBinding>,
    pub sidebar_binding: Arc<SidebarWorkbenchBinding>,
    pub extra_runtimes: Vec<Arc<SessionRuntime>>,
    pub extra_run_bindings: Vec<Arc<RunWorkbenchBinding>>,
    pub workspace_binding: Arc<WorkspaceBinding>,
    pub workbench: SharedAgentWorkbench,
    pub data_root: PathBuf,
    pub live_kernel_process: Option<LiveKernelProcess>,
}

fn resolve_data_root(custom: Option<&PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = custom {
        return Ok(dir.clone());
    }
    if let Some(dir) = std::env::var_os("TEKESUI_APPHOST_DATA_DIR") {
        let dir = PathBuf::from(dir);
        anyhow::ensure!(
            dir.is_absolute(),
            "TEKESUI_APPHOST_DATA_DIR must be an absolute path"
        );
        return Ok(dir);
    }
    Ok(std::env::temp_dir().join(format!("tekes-agent-ui-demo-{}", std::process::id())))
}

pub fn initialize_topology_a_runtime(options: &TopologyALaunchOptions) -> Result<TopologyARuntime> {
    let executor = Arc::new(tokio::runtime::Runtime::new()?);
    let data_root = resolve_data_root(options.data_dir.as_ref())?;
    std::fs::create_dir_all(&data_root)?;

    let workbench = SharedAgentWorkbench::new();
    workbench.set_local_file_picker(|initial_dir| {
        tekes_ui_platform_macos::pick_file(initial_dir)
            .map(|path| path.to_string_lossy().into_owned())
    });
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();

    struct EndpointInputs {
        endpoint_id: String,
        connector: Arc<dyn EndpointConnector>,
        wse_endpoint: Arc<dyn WorkspaceServiceEndpoint>,
        initial_session_id: Option<String>,
        ws_id: String,
        active_cwd: Option<String>,
        live_tools: bool,
        live_kernel_process: Option<LiveKernelProcess>,
    }

    let EndpointInputs {
        endpoint_id,
        connector,
        wse_endpoint,
        initial_session_id,
        ws_id,
        active_cwd,
        live_tools,
        live_kernel_process,
    } = if options.live_kernel {
        let live_opts = LiveKernelOptions::with_defaults(
            options.cwd.clone(),
            options.kernel_data_root.clone(),
            options.kernel_bin_dir.clone(),
            options.settings_path.clone(),
            options.credential_env.clone(),
        )?;
        let cwd_str = live_opts.cwd.to_string_lossy().into_owned();
        let live = LiveKernelProcess::launch(&live_opts)?;
        let kernel = KernelConnector::new("tekes-live", &live.url, live.bearer.clone())?;
        let fs_wse = ReadOnlyFsWorkspaceEndpoint::open("ws-live-fs", &live_opts.cwd)?;
        EndpointInputs {
            endpoint_id: "tekes-live".to_owned(),
            connector: Arc::new(kernel),
            wse_endpoint: Arc::new(fs_wse),
            initial_session_id: None,
            ws_id: "ws-live-fs".to_owned(),
            active_cwd: Some(cwd_str),
            live_tools: true,
            live_kernel_process: Some(live),
        }
    } else if let Some(cfg_path) = &options.endpoint_config {
        let cfg = EndpointJsonConfig::from_file(cfg_path)?;
        let cwd_str = cfg.cwd.to_string_lossy().into_owned();
        let kernel = KernelConnector::new(&cfg.endpoint_id, &cfg.url, cfg.bearer.clone())?;
        let fs_wse = ReadOnlyFsWorkspaceEndpoint::open("ws-kernel-fs", &cfg.cwd)?;
        EndpointInputs {
            endpoint_id: cfg.endpoint_id,
            connector: Arc::new(kernel),
            wse_endpoint: Arc::new(fs_wse),
            initial_session_id: cfg.sessions.first().cloned(),
            ws_id: "ws-kernel-fs".to_owned(),
            active_cwd: Some(cwd_str),
            live_tools: true,
            live_kernel_process: None,
        }
    } else {
        let sep = FixtureSessionEndpoint::with_timing(Duration::ZERO, Duration::from_millis(8));
        let d_wse = Arc::new(DeterministicWorkspaceEndpoint::new("ws-main"));
        EndpointInputs {
            endpoint_id: "fixture".to_owned(),
            connector: Arc::new(sep),
            wse_endpoint: d_wse as Arc<dyn WorkspaceServiceEndpoint>,
            initial_session_id: Some(DEFAULT_MAIN_SESSION_ID.to_owned()),
            ws_id: "ws-main".to_owned(),
            active_cwd: None,
            live_tools: false,
            live_kernel_process: None,
        }
    };

    let (runtime, controller) = executor.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(&endpoint_id, connector));
        runtime.wait_ready(Duration::from_secs(10)).await?;
        let controller = Arc::new(RunController::new(Arc::clone(&runtime))?);
        Ok::<_, anyhow::Error>((runtime, controller))
    })?;

    let run_binding = {
        let _guard = executor.enter();
        RunWorkbenchBinding::new(
            &endpoint_id,
            Arc::clone(&runtime),
            controller,
            executor.handle().clone(),
            Arc::clone(&wake),
        )
    };

    if let Some(cwd_str) = &active_cwd {
        run_binding.set_default_cwd(cwd_str.clone());
    }
    if live_tools {
        run_binding.set_live_kernel_tools(true);
        run_binding.refresh_controls_blocking();
    }

    if let Some(sid) = initial_session_id {
        run_binding.open_initial_session(&sid)?;
    } else {
        let first_non_child = {
            let store = runtime.snapshot();
            let mut candidates: Vec<(u64, String)> = store
                .sessions
                .iter()
                .filter_map(|(id, proj)| {
                    let summary = proj.summary.as_ref()?;
                    if summary
                        .get("parentSessionId")
                        .and_then(|v| v.as_str())
                        .is_some()
                    {
                        return None;
                    }
                    let updated = summary["updatedAt"].as_f64().unwrap_or(0.0).max(0.0) as u64;
                    Some((updated, id.clone()))
                })
                .collect();
            candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            candidates.into_iter().next().map(|(_, id)| id)
        };
        if let Some(first_sid) = first_non_child {
            run_binding.open_initial_session(&first_sid)?;
        } else if live_tools && let Some(cwd_str) = &active_cwd {
            let _ = run_binding.create_session_blocking(cwd_str)?;
        }
    }
    if live_tools {
        run_binding.refresh_controls_blocking();
    }
    workbench.attach_run_binding(Arc::clone(&run_binding));

    let ws_binding = WorkspaceBinding::new(
        ws_id,
        wse_endpoint,
        executor.handle().clone(),
        Arc::clone(&wake),
    );
    let _ = ws_binding.refresh_all_blocking();
    workbench.attach_workspace_binding(Arc::clone(&ws_binding));

    let hs_binding = {
        let _guard = executor.enter();
        HarnessSettingsBinding::new(
            Arc::clone(&runtime),
            executor.handle().clone(),
            Arc::clone(&wake),
        )
    };
    let _ = hs_binding.refresh_blocking();
    workbench.attach_harness_settings_binding(hs_binding);

    let prefs_path = data_root.join("thread-preferences.json");
    let fresh_prefs = !prefs_path.exists();
    let thread_prefs = ThreadPreferences::open(&prefs_path, "tekes-agent-ui-demo")
        .ok()
        .map(Arc::new);
    let sidebar_binding = {
        let _guard = executor.enter();
        SidebarWorkbenchBinding::new(executor.handle().clone(), Arc::clone(&wake), thread_prefs)
    };
    sidebar_binding.register_run_binding(Arc::clone(&run_binding));

    let mut extra_runtimes = Vec::new();
    let mut extra_run_bindings = Vec::new();
    if !options.live_kernel && options.endpoint_config.is_none() {
        let pi_connector = Arc::new(FixtureSessionEndpoint::secondary_pi_fixture(
            Duration::ZERO,
            Duration::from_millis(8),
        ));
        let (pi_runtime, pi_controller) = executor.block_on(async {
            let pi_rt = Arc::new(SessionRuntime::spawn("pi-local", pi_connector));
            pi_rt.wait_ready(Duration::from_secs(10)).await?;
            let pi_ctrl = Arc::new(RunController::new(Arc::clone(&pi_rt))?);
            Ok::<_, anyhow::Error>((pi_rt, pi_ctrl))
        })?;
        let pi_run_binding = {
            let _guard = executor.enter();
            RunWorkbenchBinding::new(
                "pi-local",
                Arc::clone(&pi_runtime),
                pi_controller,
                executor.handle().clone(),
                Arc::clone(&wake),
            )
        };
        workbench.attach_run_binding(Arc::clone(&pi_run_binding));
        sidebar_binding.register_run_binding(Arc::clone(&pi_run_binding));
        if fresh_prefs {
            let seed_pin = SessionAddress {
                endpoint_id: "fixture".to_owned(),
                session_id: DEFAULT_MAIN_SESSION_ID.to_owned(),
            };
            sidebar_binding.toggle_pin(&seed_pin);
        }
        extra_runtimes.push(pi_runtime);
        extra_run_bindings.push(pi_run_binding);
    }
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));

    if options.endpoint_config.is_some() || options.live_kernel {
        executor.block_on(async {
            tokio::time::sleep(Duration::from_millis(80)).await;
        });
    }

    Ok(TopologyARuntime {
        executor,
        runtime,
        run_binding,
        sidebar_binding,
        extra_runtimes,
        extra_run_bindings,
        workspace_binding: ws_binding,
        workbench,
        data_root,
        live_kernel_process,
    })
}

pub fn build_topology_a_containers_and_options(
    rt: &TopologyARuntime,
    swap_focus: bool,
) -> Result<(
    Vec<Container>,
    PresentationOptions,
    Vec<tekes_ui_app_host::ContainerFactory>,
)> {
    let wb = &rt.workbench;

    let sidebar = SessionSidebarContainer::build("agent-sidebar", wb.clone())?
        .toolbar_host(ContainerToolbarHost::Window);
    let run_container = AgentRunContainer::build("agent-run", wb.clone())?;
    let summary_tab = SummaryContainer::build_tab("agent-summary", wb.clone())?;
    let files_tab = WorkspaceFilesContainer::build("workspace-files", wb.clone())?;
    let changes_tab = WorkspaceChangesContainer::build("workspace-changes", wb.clone())?;

    let containers: Vec<Container> = vec![
        sidebar.into(),
        run_container.into(),
        summary_tab.into(),
        files_tab.into(),
        changes_tab.into(),
    ];

    let (focus_id, others_ids, selected_tab) = if swap_focus {
        (
            "workspace-files",
            vec![
                "agent-run".to_owned(),
                "agent-summary".to_owned(),
                "workspace-changes".to_owned(),
            ],
            OthersTab::Container("agent-run".to_owned()),
        )
    } else {
        (
            "agent-run",
            vec![
                "agent-summary".to_owned(),
                "workspace-files".to_owned(),
                "workspace-changes".to_owned(),
            ],
            OthersTab::Container("agent-summary".to_owned()),
        )
    };

    let mut others_opts = OthersOptions::new(others_ids);
    others_opts.selected = Some(selected_tab);

    let mut presentation = PresentationOptions::new(focus_id)
        .nav_bar("agent-sidebar")
        .navigation_toolbar("agent-sidebar")
        .workspace_switch(true)
        .others(others_opts);
    presentation.nav_width = 236.0;
    presentation.focus_fraction = 0.62;

    let factories = vec![
        ArtifactViewerContainer::factory("artifact-viewer", wb.clone(), None),
        ChildRunContainer::factory("child-run", wb.clone()),
        SideChatContainer::factory("sidechat", wb.clone()),
    ];

    Ok((containers, presentation, factories))
}

pub fn build_topology_a_app(
    rt: &TopologyARuntime,
    options: &TopologyALaunchOptions,
) -> Result<AppWindow> {
    let (containers, presentation, factories) =
        build_topology_a_containers_and_options(rt, options.swap_focus)?;
    let _ = PresentationState::new(&containers, presentation.clone())?;

    let settings_file = rt.data_root.join("settings/agentkit.toml");
    let settings_owner = build_agent_settings_owner(settings_file)?;

    let initial_session = rt
        .run_binding
        .current_scope()
        .unwrap_or_else(|| RunScope::main(rt.run_binding.endpoint_id(), DEFAULT_MAIN_SESSION_ID));

    let app = AppWindow::from_containers(containers, presentation)?
        .app_name("Tekes")
        .window_title("Tekes")
        .theme(options.theme)
        .navigation(
            NavigationOptions::scoped(&rt.data_root, "topology-a-workbench")?.initial_entries(
                vec![navigation::Entry {
                    id: format!(
                        "visit-0:{}:{}",
                        initial_session.endpoint_id, initial_session.session_id
                    ),
                    route: "agent-session".to_owned(),
                    params: json!({
                        "endpointId": initial_session.endpoint_id,
                        "sessionId": initial_session.session_id,
                    }),
                }],
            ),
        )
        .shared_settings(settings_owner)
        .container_factories(factories)?;

    Ok(app)
}

pub fn render_topology_a_offscreen_png(
    app: AppWindow,
    path: &Path,
    width: u32,
    height: u32,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let (_menus, mut hosted) = app.into_window_handler()?;
    let mut gpu = Renderer::new_headless()?;
    let scale: u32 = 2;
    let rgba = hosted.render_headless_rgba8(&mut gpu, (width, height), scale)?;
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(file, width * scale, height * scale);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&rgba)?;
    Ok(())
}
