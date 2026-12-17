//! What a process does, deduced from its name and command line.

/// Splits a command line, respecting quotes.
pub fn split(cmd: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in cmd.chars() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

fn base(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The name without `.exe`, in lower case.
pub fn stem(name: &str) -> String {
    let n = name.to_lowercase();
    n.strip_suffix(".exe").unwrap_or(&n).to_owned()
}

const BROWSERS: [&str; 12] = [
    "brave",
    "chrome",
    "msedge",
    "chromium",
    "vivaldi",
    "opera",
    "firefox",
    "librewolf",
    "zen",
    "google-chrome",
    "brave-browser",
    "thorium",
];

pub fn is_browser(name: &str) -> bool {
    BROWSERS.contains(&stem(name).as_str())
}

pub fn describe(name: &str, cmd: &str) -> String {
    let s = stem(name);
    let args = split(cmd);
    let flag =
        |k: &str| args.iter().find_map(|a| a.strip_prefix(k).and_then(|r| r.strip_prefix('=')));
    if let Some(kind) = flag("--type") {
        return chromium(&s, kind, &args, &flag);
    }
    if args.iter().any(|a| a == "-contentproc") {
        let what = match args.last().map(String::as_str) {
            Some("tab") => "Web page",
            Some("extension") => "Extensions",
            Some("gpu") => "Drawing on the graphics card",
            Some("socket") => "Network",
            Some("rdd") => "Video and sound decoding",
            Some("utility") => "Internal services (sound, video)",
            Some("privilegedabout") => "Firefox internal pages",
            _ => "Firefox secondary process",
        };
        return what.into();
    }
    // Electron (VS Code, Slack) starts its extensions as `Code.exe ...\server.js`.
    if let Some(a) = args.get(1).filter(|a| [".js", ".mjs", ".cjs"].iter().any(|e| a.ends_with(e)))
    {
        return format!("Runs {}", label(a));
    }
    if let Some(r) = script(&s, &args) {
        return r;
    }
    let after =
        |k: &str| args.iter().position(|a| a.eq_ignore_ascii_case(k)).and_then(|i| args.get(i + 1));
    match s.as_str() {
        "svchost" => after("-s").map_or("Windows service host".into(), |n| format!("Service {n}")),
        "ssh" => cut(&format!("SSH connection {}", args.get(1..).unwrap_or_default().join(" "))),
        "cloudflared" | "ngrok" | "devtunnel" | "code-tunnel" | "lt" => {
            cut(&format!("Tunnel: {}", args.get(1..).unwrap_or_default().join(" ")))
        }
        _ => known(&s).into(),
    }
}

fn chromium<'a>(
    name: &str,
    kind: &str,
    args: &[String],
    flag: &dyn Fn(&str) -> Option<&'a str>,
) -> String {
    let has = |k: &str| args.iter().any(|a| a == k);
    let what = match kind {
        "renderer" if has("--extension-process") => "Browser extension".into(),
        "renderer" if has("--instant-process") => "New tab".into(),
        "renderer" if is_browser(name) || name == "msedgewebview2" => "Web page".into(),
        "renderer" => "App interface".into(),
        "gpu-process" => "Drawing on the graphics card".into(),
        "crashpad-handler" => "Error reporting".into(),
        "zygote" => "Template for new processes".into(),
        "broker" => "Sandbox broker".into(),
        "ppapi" => "Plugin".into(),
        "utility" => {
            let sub = flag("--utility-sub-type").unwrap_or_default();
            match sub.rsplit('.').next().unwrap_or_default() {
                "NetworkService" => "Network".into(),
                "StorageService" => "Storage (cache, cookies)".into(),
                "AudioService" => "Sound".into(),
                "VideoCaptureService" => "Camera".into(),
                "NodeService" => "Extensions and Node services".into(),
                "ProxyResolverFactory" | "ProxyResolver" => "Proxy lookup".into(),
                "CdmServiceBroker" | "CdmService" => "Protected content (DRM)".into(),
                "DataDecoderService" => "Image and data decoding".into(),
                "OnDeviceModelService" => "Local AI model".into(),
                "ProcessorMetrics" => "Processor measurement".into(),
                "" => "Internal service".into(),
                o => format!("Internal service: {}", o.trim_end_matches("Service")),
            }
        }
        o => format!("Process {o}"),
    };
    match flag("--webview-exe-name") {
        Some(app) => format!("{what}, for {app}"),
        None => what,
    }
}

/// Interpreters say too little by themselves: what runs inside them matters.
fn script(name: &str, args: &[String]) -> Option<String> {
    let rest = args.get(1..).unwrap_or_default();
    let file = || rest.iter().find(|a| !a.starts_with('-')).map(|a| label(a));
    let after = |keys: &[&str]| {
        let at = rest.iter().position(|a| keys.iter().any(|k| a.eq_ignore_ascii_case(k)))?;
        rest.get(at + 1)
    };
    let python = name
        .strip_prefix("python")
        .is_some_and(|r| r.trim_start_matches('w').chars().all(|c| c.is_ascii_digit() || c == '.'));
    let what = match name {
        _ if python => after(&["-m"]).cloned().or_else(file),
        "node" | "nodejs" | "bun" | "deno" | "ruby" | "php" | "perl" | "wscript" | "cscript" => {
            file()
        }
        "dotnet" => file(),
        "java" | "javaw" => after(&["-jar"]).map(|a| base(a).to_owned()).or_else(|| {
            // After -cp comes the list of libraries, not the class.
            let cp = after(&["-cp", "-classpath", "--class-path"]);
            rest.iter().find(|a| !a.starts_with('-') && Some(*a) != cp).cloned()
        }),
        "powershell" | "pwsh" => after(&["-file", "-f"]).map(|a| base(a).to_owned()),
        "cmd" => after(&["/c", "/k"]).map(|a| cut(a)),
        "bash" | "sh" | "zsh" | "dash" | "fish" => after(&["-c"]).map(|a| cut(a)).or_else(file),
        _ => return None,
    };
    Some(what.map_or_else(
        || {
            if matches!(name, "cmd" | "powershell" | "pwsh" | "bash" | "sh" | "zsh" | "fish") {
                "Terminal".into()
            } else {
                String::new()
            }
        },
        |w| format!("Runs {w}"),
    ))
}

fn cut(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 60 {
        s.chars().take(57).chain("...".chars()).collect()
    } else {
        s.into()
    }
}

/// `...\node_modules\vite\bin\vite.js` -> `vite`
fn label(path: &str) -> String {
    let p = path.replace('\\', "/");
    let file = base(&p);
    let file = match file {
        "tsserver.js" | "typingsInstaller.js" => return format!("{file} (TypeScript analysis)"),
        f => f,
    };
    if let Some((_, r)) = p.split_once("/extensions/")
        && let Some((dir, _)) = r.split_once('/')
    {
        // "ms-python.vscode-pylance-2026.4.1" -> "ms-python.vscode-pylance"
        let end = dir.match_indices('-').find(|(i, _)| {
            dir[i + 1..].starts_with(|c: char| c.is_ascii_digit()) && dir[i + 1..].contains('.')
        });
        return format!("extension {}", &dir[..end.map_or(dir.len(), |e| e.0)]);
    }
    if let Some((_, r)) = p.rsplit_once("node_modules/") {
        let mut parts = r.split('/').filter(|x| *x != ".bin");
        let first = parts.next().unwrap_or(file);
        return match first.starts_with('@') {
            true => format!("{first}/{}", parts.next().unwrap_or_default()),
            false => first.to_owned(),
        };
    }
    file.to_owned()
}

fn known(name: &str) -> &'static str {
    match name {
        "system" => "The Windows kernel and drivers",
        "registry" => "The Windows registry",
        "memory compression" => "Compressed memory",
        "secure system" => "Protected area of Windows",
        "smss" => "Session startup",
        "csrss" => "The Windows session",
        "wininit" => "Windows startup",
        "winlogon" => "Signing in",
        "services" => "Service management",
        "lsass" => "Passwords and authentication",
        "lsaiso" => "Passwords, isolated area",
        "dwm" => "Window drawing",
        "explorer" => "Taskbar, desktop and folders",
        "fontdrvhost" => "Fonts",
        "conhost" | "openconsole" => "Console window",
        "runtimebroker" => "Store app permissions",
        "dllhost" => "COM components",
        "taskhostw" => "Scheduled tasks",
        "sihost" => "Windows interface elements",
        "ctfmon" => "Keyboard and languages",
        "audiodg" => "Sound",
        "spoolsv" => "Printing",
        "searchindexer" | "searchprotocolhost" | "searchfilterhost" => "Indexing for search",
        "searchhost" | "searchapp" => "Start search",
        "startmenuexperiencehost" => "Start menu",
        "shellexperiencehost" | "shellhost" => "Windows panels",
        "textinputhost" => "On-screen keyboard and emoji",
        "widgets" | "widgetservice" => "Widgets",
        "wmiprvse" => "WMI queries",
        "msmpeng" => "Microsoft Defender, scanning",
        "nissrv" => "Microsoft Defender, network",
        "mpdefendercoreservice" => "Microsoft Defender",
        "securityhealthservice" | "securityhealthsystray" => "Windows Security",
        "smartscreen" => "Checks downloaded programs",
        "applicationframehost" => "Frame of Store apps",
        "systemsettings" => "Settings",
        "tiworker" | "trustedinstaller" => "Installing Windows updates",
        "mousocoreworker" | "usoclient" => "Looking for Windows updates",
        "vmmem" | "vmmemwsl" => "Virtual machine (WSL)",
        "vmwp" => "Hyper-V virtual machine",
        "wslhost" | "wslrelay" | "wslservice" | "wsl" => "Linux in Windows (WSL)",
        "werfault" => "Error reporting",
        "crashpad_handler" => "Error reporting",
        "gopls" => "Go code analysis",
        "rust-analyzer" => "Rust code analysis",
        "rg" => "Searching in files",
        "systemd" => "System startup and services",
        "systemd-journald" => "System journal",
        "dbus-daemon" | "dbus-broker" => "Messages between programs",
        "pipewire" | "wireplumber" | "pulseaudio" => "Sound",
        "networkmanager" => "Network",
        "xorg" | "xwayland" => "Graphics server",
        "kthreadd" => "The Linux kernel",
        _ => "",
    }
}

/// Programs that only start other programs; what they start is not "theirs".
pub fn is_launcher(name: &str) -> bool {
    matches!(
        stem(name).as_str(),
        "explorer"
            | "services"
            | "svchost"
            | "wininit"
            | "winlogon"
            | "smss"
            | "sihost"
            | "userinit"
            | "taskhostw"
            | "system"
            | "runtimebroker"
            | "systemd"
            | "init"
            | "gnome-shell"
            | "plasmashell"
            | "kwin_wayland"
            | "sway"
            | "hyprland"
            | "xfce4-session"
            | "gnome-session-binary"
            | "sddm"
            | "gdm3"
    )
}

/// Programs that expose a local port to the internet or move it to another machine.
pub fn is_tunnel(name: &str, cmd: &str) -> bool {
    match stem(name).as_str() {
        "cloudflared" | "ngrok" | "devtunnel" | "code-tunnel" | "lt" | "localtunnel" | "bore"
        | "frpc" | "zrok" => true,
        "ssh" => split(cmd).iter().any(|a| {
            ["-L", "-R", "-D"].iter().any(|f| a.starts_with(f)) || a.contains("RemoteForward")
        }),
        "node" | "bun" => cmd.contains("localtunnel") || cmd.contains("untun"),
        _ => false,
    }
}

/// `ssh` opens ports only to lead them elsewhere, even if the config asks for it.
pub fn listens_as_tunnel(name: &str, cmd: &str) -> bool {
    stem(name) == "ssh" || is_tunnel(name, cmd)
}

/// The local ports that a tunnel program exposes, according to its command.
pub fn tunnel_ports(cmd: &str) -> Vec<u16> {
    let mut out = Vec::new();
    for host in ["localhost:", "127.0.0.1:", "[::1]:"] {
        for (i, _) in cmd.match_indices(host) {
            let d: String =
                cmd[i + host.len()..].chars().take_while(char::is_ascii_digit).collect();
            out.extend(d.parse::<u16>());
        }
    }
    // `ngrok http 3000`, `lt --port 3000`
    let args = split(cmd);
    for w in args.windows(2) {
        if matches!(w[0].as_str(), "http" | "https" | "tcp" | "--port" | "-p") {
            out.extend(w[1].parse::<u16>());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Integrated cards reserve little memory and have known names.
pub fn gpu_is_dedicated(name: &str, vram: u64) -> bool {
    let n = name.to_lowercase();
    let built_in =
        ["uhd graphics", "hd graphics", "iris", "radeon(tm) graphics", "vega 8", "vega 11"];
    !built_in.iter().any(|b| n.contains(b)) && vram >= 1 << 30
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_roles() {
        let d = describe;
        let brave = r#""C:\Program Files\Brave\brave.exe" --type=renderer --lang=ro"#;
        assert_eq!(d("brave.exe", brave), "Web page");
        assert_eq!(d("Code.exe", "Code.exe --type=renderer"), "App interface");
        let net = "x --type=utility --utility-sub-type=network.mojom.NetworkService";
        assert_eq!(d("brave.exe", net), "Network");
        let vite = r#"node "D:\a site\node_modules\vite\bin\vite.js" --port 5173"#;
        assert_eq!(d("node.exe", vite), "Runs vite");
        let ext =
            r"Code.exe c:\u\.vscode\extensions\ms-python.vscode-pylance-2026.4.1\dist\a.js --x";
        assert_eq!(d("Code.exe", ext), "Runs extension ms-python.vscode-pylance");
        let py = r"C:\py\python3.12.exe -m http.server 8000";
        assert_eq!(d("python3.12.exe", py), "Runs http.server");
        assert_eq!(d("svchost.exe", "svchost.exe -k netsvcs -p -s wuauserv"), "Service wuauserv");
        assert_eq!(d("cmd.exe", "cmd"), "Terminal");
        assert!(is_tunnel("ssh.exe", "ssh -N -R 80:localhost:3000 x"));
        assert!(!is_tunnel("ssh.exe", "ssh server"));
        assert_eq!(tunnel_ports("cloudflared tunnel --url http://localhost:5173"), [5173]);
        assert_eq!(tunnel_ports("ssh -R 80:127.0.0.1:3000 x"), [3000]);
        assert_eq!(tunnel_ports("ngrok http 8080"), [8080]);
        assert!(gpu_is_dedicated("NVIDIA GeForce RTX 4070", 12 << 30));
        assert!(!gpu_is_dedicated("Intel(R) UHD Graphics 770", 128 << 20));
    }
}
