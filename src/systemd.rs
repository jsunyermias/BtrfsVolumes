//! systemd timers over D-Bus. Anything that changes something asks for interactive
//! authorization (polkit) when not running as root.

use zbus::zvariant::OwnedObjectPath;
use zbus::{proxy, Connection};

#[proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1",
    gen_blocking = false
)]
pub trait Manager {
    fn get_unit_file_state(&self, file: &str) -> zbus::Result<String>;

    fn load_unit(&self, name: &str) -> zbus::Result<OwnedObjectPath>;

    /// Unit files (including disabled ones): (path, state).
    fn list_unit_files_by_patterns(&self, states: &[&str], patterns: &[&str]) -> zbus::Result<Vec<(String, String)>>;

    /// Loaded units (includes instances of templates in use).
    #[allow(clippy::type_complexity)]
    fn list_units_by_patterns(
        &self,
        states: &[&str],
        patterns: &[&str],
    ) -> zbus::Result<Vec<(String, String, String, String, String, String, OwnedObjectPath, u32, String, OwnedObjectPath)>>;

    #[zbus(allow_interactive_auth)]
    fn enable_unit_files(
        &self,
        files: &[&str],
        runtime: bool,
        force: bool,
    ) -> zbus::Result<(bool, Vec<(String, String, String)>)>;

    #[zbus(allow_interactive_auth)]
    fn disable_unit_files(&self, files: &[&str], runtime: bool) -> zbus::Result<Vec<(String, String, String)>>;

    #[zbus(allow_interactive_auth)]
    fn reload(&self) -> zbus::Result<()>;

    #[zbus(allow_interactive_auth)]
    fn start_unit(&self, name: &str, mode: &str) -> zbus::Result<OwnedObjectPath>;

    #[zbus(allow_interactive_auth)]
    fn stop_unit(&self, name: &str, mode: &str) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(interface = "org.freedesktop.systemd1.Unit", default_service = "org.freedesktop.systemd1", gen_blocking = false)]
pub trait Unit {
    #[zbus(property)]
    fn active_state(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn description(&self) -> zbus::Result<String>;
}

#[proxy(interface = "org.freedesktop.systemd1.Timer", default_service = "org.freedesktop.systemd1", gen_blocking = false)]
pub trait Timer {
    /// µs since the epoch; 0 if there is no next run.
    #[zbus(property)]
    fn next_elapse_u_sec_realtime(&self) -> zbus::Result<u64>;

    /// µs since the epoch; 0 if it has never fired.
    #[zbus(property)]
    fn last_trigger_u_sec(&self) -> zbus::Result<u64>;

    /// The unit it triggers (usually a service).
    #[zbus(property)]
    fn unit(&self) -> zbus::Result<String>;
}

#[proxy(interface = "org.freedesktop.systemd1.Service", default_service = "org.freedesktop.systemd1", gen_blocking = false)]
pub trait Service {
    /// “success”, “exit-code”, “signal”…
    #[zbus(property)]
    fn result(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn exec_main_status(&self) -> zbus::Result<i32>;

    /// µs since the epoch; 0 if it has never finished.
    #[zbus(property)]
    fn exec_main_exit_timestamp(&self) -> zbus::Result<u64>;

    /// ExecStart commands: (program, arguments, …), with the specifiers already resolved.
    #[allow(clippy::type_complexity)]
    #[zbus(property)]
    fn exec_start(&self) -> zbus::Result<Vec<(String, Vec<String>, bool, u64, u64, u64, u64, u32, i32, i32)>>;
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TimerStatus {
    pub installed: bool,
    pub enabled: bool,
    pub active: bool,
    /// Seconds since the epoch.
    pub next: Option<i64>,
    pub last: Option<i64>,
    /// How the last run of the service ended, if it has ever ended.
    pub last_result: Option<(String, i32)>,
}

fn usec(v: u64) -> Option<i64> {
    (v != 0 && v != u64::MAX).then_some((v / 1_000_000) as i64)
}

#[derive(Clone)]
pub struct Systemd {
    conn: Connection,
    pub manager: ManagerProxy<'static>,
}

impl Systemd {
    pub async fn connect() -> zbus::Result<Self> {
        let conn = Connection::system().await?;
        let manager = ManagerProxy::new(&conn).await?;
        Ok(Self { conn, manager })
    }

    /// Does this unit file (or the template of this instance) exist?
    pub async fn installed(&self, unit: &str) -> bool {
        self.manager.get_unit_file_state(unit).await.is_ok()
    }

    pub async fn status(&self, timer: &str, service: &str) -> TimerStatus {
        let Ok(state) = self.manager.get_unit_file_state(timer).await else {
            return TimerStatus::default();
        };
        let mut st = TimerStatus {
            installed: true,
            enabled: state.starts_with("enabled") || state == "linked",
            ..Default::default()
        };
        if let Ok(path) = self.manager.load_unit(timer).await {
            if let Ok(b) = UnitProxy::builder(&self.conn).path(path.clone()) {
                if let Ok(unit) = b.build().await {
                    st.active = unit.active_state().await.map(|s| s == "active").unwrap_or(false);
                }
            }
            if let Ok(b) = TimerProxy::builder(&self.conn).path(path) {
                if let Ok(t) = b.build().await {
                    st.next = t.next_elapse_u_sec_realtime().await.ok().and_then(usec);
                    st.last = t.last_trigger_u_sec().await.ok().and_then(usec);
                }
            }
        }
        if let Ok(path) = self.manager.load_unit(service).await {
            if let Ok(b) = ServiceProxy::builder(&self.conn).path(path) {
                if let Ok(s) = b.build().await {
                    let finished = s.exec_main_exit_timestamp().await.ok().and_then(usec).is_some();
                    if finished {
                        if let (Ok(r), Ok(code)) = (s.result().await, s.exec_main_status().await) {
                            st.last_result = Some((r, code));
                        }
                    }
                }
            }
        }
        st
    }

    /// Names of all timers, enabled or not (without templates).
    pub async fn timers(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .manager
            .list_unit_files_by_patterns(&[], &["*.timer"])
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(path, _)| path.rsplit('/').next().map(str::to_string))
            .collect();
        if let Ok(loaded) = self.manager.list_units_by_patterns(&[], &["*.timer"]).await {
            names.extend(loaded.into_iter().map(|u| u.0));
        }
        names.retain(|n| !n.contains("@."));
        names.sort();
        names.dedup();
        names
    }

    /// What a timer triggers: (service, timer description,
    /// the service's ExecStart commands as argument lists).
    pub async fn timer_command(&self, timer: &str) -> Option<(String, String, Vec<Vec<String>>)> {
        let path = self.manager.load_unit(timer).await.ok()?;
        let t = TimerProxy::builder(&self.conn).path(path.clone()).ok()?.build().await.ok()?;
        let service = t.unit().await.ok()?;
        let description = match UnitProxy::builder(&self.conn).path(path).ok()?.build().await {
            Ok(u) => u.description().await.unwrap_or_default(),
            Err(_) => String::new(),
        };
        let spath = self.manager.load_unit(&service).await.ok()?;
        let svc = ServiceProxy::builder(&self.conn).path(spath).ok()?.build().await.ok()?;
        let cmds = svc.exec_start().await.ok()?.into_iter().map(|c| c.1).collect();
        Some((service, description, cmds))
    }
}
