//! The Ports page: what is open, by whom, from which app and who can reach it.
use super::*;
use procs::chain;

/// An open port, with everything known about it.
#[derive(Clone)]
pub struct Open {
    port: u16,
    proto: &'static str,
    pid: Option<u32>,
    /// Listens for other computers too, not just this one.
    public: bool,
    cwd: String,
    tunnel: Option<String>,
}

pub struct Ports {
    data: Job<(Vec<Conn>, Vec<Open>)>,
    at: f64,
    open_only: bool,
    hide_system: bool,
    filter: String,
    grid: Grid,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            data: Job::default(),
            at: f64::MIN,
            open_only: true,
            hide_system: true,
            filter: String::new(),
            grid: Grid::new(2, false),
        }
    }
}

impl Ports {
    pub fn poll(&mut self) {
        self.data.poll();
    }
}

fn local(addr: &str) -> bool {
    addr.starts_with("127.") || addr == "[::1]"
}

fn read(snap: &Snapshot) -> (Vec<Conn>, Vec<Open>) {
    let conns = sys::connections();
    // Ports exposed by tunnel programs: from their command or from their connections.
    let mut tunnels: HashMap<u16, String> = HashMap::new();
    for p in snap.procs.iter().filter(|p| roles::is_tunnel(&p.name, &p.id.cmd)) {
        let mine = conns.iter().filter(|c| c.pid == Some(p.key.pid) && c.state == "connected");
        let used = mine.filter_map(|c| {
            let (ip, port) = c.remote.rsplit_once(':')?;
            local(ip).then(|| port.parse().ok())?
        });
        for port in roles::tunnel_ports(&p.id.cmd).into_iter().chain(used) {
            tunnels.entry(port).or_insert_with(|| roles::stem(&p.name));
        }
    }
    let mut open: HashMap<(u16, Option<u32>, bool), Open> = HashMap::new();
    for c in &conns {
        let udp = c.proto.starts_with("UDP");
        if c.state != "listening" && !udp {
            continue;
        }
        // IPv4 and IPv6 of the same program are one port to a person.
        let e = open.entry((c.local_port, c.pid, udp)).or_insert_with(|| Open {
            port: c.local_port,
            proto: if udp { "UDP" } else { "TCP" },
            pid: c.pid,
            public: false,
            cwd: String::new(),
            tunnel: tunnels.get(&c.local_port).filter(|_| !udp).cloned(),
        });
        e.public |= !local(&c.local);
    }
    let mut open: Vec<Open> = open.into_values().collect();
    let mut seen: HashMap<u32, String> = HashMap::new();
    for o in &mut open {
        if let Some(pid) = o.pid {
            o.cwd = seen.entry(pid).or_insert_with(|| sys::cwd(pid).unwrap_or_default()).clone();
        }
    }
    (conns, open)
}

/// The current folder says something only if it belongs to a project, not to the system.
fn project(cwd: &str) -> &str {
    let l = cwd.to_lowercase().replace('\\', "/");
    let boring = l.len() <= 3
        || l == "/"
        || ["/windows", "/program files", "/programdata"]
            .iter()
            .any(|s| l.get(2..).is_some_and(|r| r.starts_with(s)))
        || ["/usr", "/proc", "/run", "/var"].iter().any(|s| l.starts_with(s));
    if boring { "" } else { cwd }
}

impl App {
    pub(super) fn ports(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        let stale = now - self.ports.at > 3.0 && !self.paused && !self.snap.procs.is_empty();
        if stale && !self.ports.data.busy() {
            self.ports.at = now;
            let snap = self.snap.clone();
            self.ports.data.start(ui.ctx(), move || read(&snap));
        }
        ui.horizontal(|ui| {
            let hint = "Search port, program, project";
            search(ui, &mut self.ports.filter, hint, &mut self.focus_filter);
            ui.checkbox(&mut self.ports.open_only, "Open ports only");
            ui.checkbox(&mut self.ports.hide_system, "Hide the system");
        });
        if self.ports.open_only { self.open_ports(ui) } else { self.all_ports(ui) }
    }

    fn open_ports(&mut self, ui: &mut Ui) {
        struct Line<'a> {
            o: &'a Open,
            p: Option<&'a Proc>,
            from: String,
        }
        let snap = self.snap.clone();
        let Some((_, open)) = &self.ports.data.value else {
            ui.spinner();
            return;
        };
        let by_pid: HashMap<u32, usize> =
            snap.procs.iter().enumerate().map(|(i, p)| (p.key.pid, i)).collect();
        let (_, _, groups) = families(&snap.procs);
        let f = self.ports.filter.trim().to_lowercase();
        let mut rows: Vec<Line> = open
            .iter()
            // UDP has no "open for connections"; here it would only be noise.
            .filter(|o| o.proto == "TCP")
            .filter_map(|o| {
                let i = o.pid.and_then(|p| by_pid.get(&p)).copied();
                if self.ports.hide_system && i.is_some_and(|i| groups[i] == Group::System) {
                    return None;
                }
                let p = i.map(|i| &snap.procs[i]);
                Some(Line { o, p, from: i.map_or(String::new(), |i| chain(&snap.procs, i)) })
            })
            .filter(|l| {
                let p =
                    l.p.map_or(String::new(), |p| format!("{} {} {}", p.name, nice(p), p.id.role));
                let all = format!("{} {p} {} {}", l.o.port, l.from, l.o.cwd).to_lowercase();
                f.is_empty() || all.contains(&f)
            })
            .collect();
        rows.sort_by_key(|l| (l.o.port, l.o.pid));
        if rows.is_empty() {
            ui.label("No open port matches.");
            return;
        }
        let ctx = ui.ctx().clone();
        let weak = ui.visuals().weak_text_color();
        let mut stop = None;
        let mut go = None;
        TableBuilder::new(ui)
            .striped(true)
            .auto_shrink([false, false])
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::exact(62.0))
            .column(Column::initial(250.0).at_least(120.0).resizable(true).clip(true))
            .column(Column::initial(220.0).at_least(100.0).resizable(true).clip(true))
            .column(Column::remainder().at_least(140.0).clip(true))
            .column(Column::exact(130.0))
            .column(Column::exact(176.0))
            .header(26.0, |mut h| {
                for t in
                    ["Port", "Program", "Opened from", "Project folder", "Who can reach it", ""]
                {
                    h.col(|ui| {
                        ui.strong(t);
                    });
                }
            })
            .body(|b| {
                b.rows(28.0, rows.len(), |mut r| {
                    let l = &rows[r.index()];
                    r.col(|ui| {
                        ui.strong(l.o.port.to_string());
                    });
                    r.col(|ui| {
                        let Some(p) = l.p else {
                            ui.label(RichText::new("another user").color(weak));
                            return;
                        };
                        self.icons.show(ui, &p.id.exe, &p.name);
                        if ui.link(nice(p)).on_hover_text("Show in Processes").clicked() {
                            go = Some(p.key);
                        }
                        ui.add(egui::Label::new(RichText::new(&*p.id.role).color(weak)).truncate())
                            .on_hover_text(&*p.id.cmd);
                    });
                    r.col(|ui| {
                        let text = if l.from.is_empty() { "-" } else { &l.from };
                        ui.add(egui::Label::new(text).truncate());
                    });
                    r.col(|ui| {
                        let cwd = project(&l.o.cwd);
                        ui.add(egui::Label::new(cwd).truncate()).on_hover_text(cwd);
                    });
                    r.col(|ui| match (&l.o.tunnel, l.o.public) {
                        (Some(t), _) => {
                            tint(ui, RED, format!("internet, {t}")).on_hover_text(
                                "A tunnel program exposes the port to the \
                                    outside.",
                            );
                        }
                        (None, true) => {
                            tint(ui, ORANGE, "local network")
                                .on_hover_text("Other computers too, if the firewall allows it.");
                        }
                        (None, false)
                            if l.p
                                .is_some_and(|p| roles::listens_as_tunnel(&p.name, &p.id.cmd)) =>
                        {
                            tint(ui, BLUE, "only me, through a tunnel").on_hover_text(
                                "The local port leads through a tunnel to another machine.",
                            );
                        }
                        (None, false) => {
                            ui.label(RichText::new("this computer only").color(weak));
                        }
                    });
                    r.col(|ui| {
                        if ui.button("Open").on_hover_text("In browser").clicked() {
                            sys::open_url(&format!("http://localhost:{}", l.o.port));
                        }
                        if let Some(p) = l.p
                            && ui.button(RichText::new("Stop").color(ink(ui, RED))).clicked()
                        {
                            stop = Some(p.key);
                        }
                    });
                });
            });
        if go.is_some() {
            self.go_to(go);
        }
        if let Some(k) = stop {
            self.ask_kill(&ctx, k, false, false);
        }
    }

    fn all_ports(&mut self, ui: &mut Ui) {
        let (_, _, groups) = families(&self.snap.procs);
        let procs: HashMap<u32, (&Proc, Group)> =
            self.snap.procs.iter().zip(groups).map(|(p, g)| (p.key.pid, (p, g))).collect();
        let conns = self.ports.data.value.as_ref().map(|v| v.0.as_slice()).unwrap_or_default();
        let rows: Vec<Vec<Cell>> = conns
            .iter()
            .filter(|c| {
                let g = c.pid.and_then(|p| procs.get(&p)).map(|p| p.1);
                !self.ports.hide_system || g != Some(Group::System)
            })
            .map(|c| {
                let p = c.pid.and_then(|p| procs.get(&p)).map(|p| p.0);
                let name = p.map_or("-", nice);
                let role = p.map_or("", |p| &*p.id.role);
                vec![
                    t(if c.pid.is_none() { "another user" } else { name }),
                    t(role),
                    n_(c.local_port as f64, c.local_port.to_string()),
                    t(c.proto),
                    t(c.state),
                    t(&*c.local),
                    t(&*c.remote),
                    n_(c.pid.unwrap_or(0) as f64, c.pid.map_or("?".into(), |p| p.to_string())),
                ]
            })
            .collect();
        let heads = [
            ("Program", 180.0),
            ("What it does", 150.0),
            ("Port", 60.0),
            ("Protocol", 70.0),
            ("State", 90.0),
            ("Local address", 150.0),
            ("Remote address", 190.0),
            ("PID", 60.0),
        ];
        self.ports.grid.filter.clone_from(&self.ports.filter);
        self.ports.grid.show(ui, "ports", &heads, &rows);
    }
}
