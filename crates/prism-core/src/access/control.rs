//! Control this computer from another one. Prism listens on nothing for this: the other
//! computer's Prism reaches this one over ssh (or Tailscale SSH) and runs `prism rpc` here
//! (`prism remote`, docs/REMOTE.md). Settings shows two ways, each with the commands this
//! computer needs once (turning its ssh server or Tailscale SSH on; Run goes through the OS's own
//! password prompt) and the commands to type on the other computer, with this computer's
//! address filled in.

use super::recipe::{Cmd, Iface, Os, Tailnet};
use serde::{Deserialize, Serialize};

/// One way to reach this computer from another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Way {
    /// `ssh` or `tailscale`.
    pub key: String,
    pub title: String,
    /// One line about it.
    pub about: String,
    /// `user@address` the other computer uses; empty when this computer has no such address.
    pub target: String,
    /// What this computer needs, once (Copy and Run).
    pub here: Vec<Cmd>,
    /// What to type on the other computer (Copy only: they run there, not here).
    pub there: Vec<Cmd>,
    /// Why this way cannot be used now (no Tailscale, say), one sentence.
    #[serde(default)]
    pub problem: Option<String>,
}

/// How a project folder is written for the other computer: `~/rel` under the home folder (any OS
/// understands it over ssh), else as it is.
pub fn project_spec(project: Option<&str>, home: Option<&str>) -> String {
    let Some(p) = project.filter(|p| !p.is_empty()) else {
        return "~/your-project".into();
    };
    let p = p.replace('\\', "/");
    if let Some(h) = home.map(|h| h.replace('\\', "/")) {
        let h = h.trim_end_matches('/');
        if let Some(rest) = p.strip_prefix(h).and_then(|r| r.strip_prefix('/')) {
            return format!("~/{rest}");
        }
    }
    p
}

fn note(id: &str, title: &str, text: &str) -> Cmd {
    Cmd {
        id: id.into(),
        title: title.into(),
        command: String::new(),
        admin: false,
        note: Some(text.into()),
    }
}

fn admin(id: &str, title: &str, command: String, note: Option<&str>) -> Cmd {
    Cmd {
        id: id.into(),
        title: title.into(),
        command,
        admin: true,
        note: note.map(String::from),
    }
}

fn there(id: &str, title: &str, command: String, note: Option<&str>) -> Cmd {
    Cmd {
        id: format!("there-{id}"),
        title: title.into(),
        command,
        admin: false,
        note: note.map(String::from),
    }
}

/// The steps on the other computer: check the connection, then add this computer's project.
fn connect_steps(target: &str, project: &str) -> Vec<Cmd> {
    vec![
        there(
            "check",
            "On the other computer: check that it can reach this one",
            format!("prism remote check {target}"),
            Some("It shows this computer's Prism and Claude. If Prism is missing here, it says how to install it."),
        ),
        there(
            "add",
            "On the other computer: add this project",
            format!("prism remote add {target}:{project}"),
            Some("The project then shows in that Prism's project list. Change the folder to open another project."),
        ),
    ]
}

/// The ways to reach this computer on `os`. `present` says which programs are installed; `user`
/// is the login name; `project` is the folder to fill in (see [`project_spec`]).
pub fn ways(
    os: Os,
    present: &dyn Fn(&str) -> bool,
    user: &str,
    ts: Option<&Tailnet>,
    ifaces: &[Iface],
    hostnames: &[String],
    project: &str,
) -> Vec<Way> {
    vec![
        ssh_way(os, present, user, ifaces, hostnames, project),
        tailscale_way(os, present, user, ts, project),
    ]
}

fn ssh_way(
    os: Os,
    present: &dyn Fn(&str) -> bool,
    user: &str,
    ifaces: &[Iface],
    hostnames: &[String],
    project: &str,
) -> Way {
    let addr = ifaces
        .iter()
        .find(|i| i.kind == "private" && !i.ip.contains(':'))
        .or_else(|| ifaces.iter().find(|i| i.kind != "loopback"))
        .map(|i| i.ip.clone())
        .or_else(|| hostnames.last().cloned());
    let target = addr
        .as_ref()
        .map_or(String::new(), |a| format!("{user}@{a}"));
    let mut here = Vec::new();
    match os {
        Os::Linux => {
            let sshd = present("sshd") || std::path::Path::new("/usr/sbin/sshd").is_file();
            if !sshd {
                let install = if present("apt-get") {
                    Some("apt-get install -y openssh-server")
                } else if present("dnf") {
                    Some("dnf install -y openssh-server")
                } else if present("zypper") {
                    Some("zypper --non-interactive install openssh-server")
                } else if present("pacman") {
                    Some("pacman -S --noconfirm openssh")
                } else {
                    None
                };
                here.push(match install {
                    Some(c) => admin("ssh-install", "Install the ssh server", c.into(), None),
                    None => note(
                        "ssh-install",
                        "Install the ssh server",
                        "Install OpenSSH's server (openssh-server) with your system's package manager.",
                    ),
                });
            }
            here.push(admin(
                "ssh-on",
                "Turn on the ssh server (now and at every start)",
                "systemctl enable --now ssh 2>/dev/null || systemctl enable --now sshd".into(),
                None,
            ));
            if present("ufw") {
                here.push(admin(
                    "ssh-ufw",
                    "Let other devices reach ssh (ufw firewall)",
                    "ufw allow 22/tcp".into(),
                    Some("Only needed when ufw is on (sudo ufw status)."),
                ));
            }
            if present("firewall-cmd") {
                here.push(admin(
                    "ssh-firewalld",
                    "Let other devices reach ssh (firewalld)",
                    "firewall-cmd --permanent --add-service=ssh && firewall-cmd --reload".into(),
                    None,
                ));
            }
        }
        Os::Macos => here.push(admin(
            "ssh-on",
            "Turn on Remote Login (the ssh server)",
            "systemsetup -setremotelogin on".into(),
            Some("Or turn on System Settings > General > Sharing > Remote Login."),
        )),
        Os::Windows => here.push(admin(
            "ssh-on",
            "Install and turn on the OpenSSH server",
            "powershell -NoProfile -Command \"Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0; Set-Service -Name sshd -StartupType Automatic; Start-Service sshd\"".into(),
            Some("Windows adds the firewall rule for port 22 itself."),
        )),
    }
    let mut there_steps = Vec::new();
    if os == Os::Windows {
        there_steps.push(note(
            "there-key",
            "On the other computer: log in with a key",
            "Put the other computer's public key (~/.ssh/id_ed25519.pub) in this computer's C:\\Users\\NAME\\.ssh\\authorized_keys, or C:\\ProgramData\\ssh\\administrators_authorized_keys for an administrator account.",
        ));
    } else if !target.is_empty() {
        there_steps.push(there(
            "key",
            "On the other computer (Linux or macOS): log in with a key, once",
            format!("ssh-copy-id {target}"),
            Some("Make a key first if it has none: ssh-keygen -t ed25519. On Windows, add the contents of ~/.ssh/id_ed25519.pub to ~/.ssh/authorized_keys here instead. Prism never uses passwords."),
        ));
    }
    let problem = target
        .is_empty()
        .then(|| "This computer has no network address now.".to_string());
    if !target.is_empty() {
        there_steps.extend(connect_steps(&target, project));
    }
    Way {
        key: "ssh".into(),
        title: "Over ssh".into(),
        about: "The other computer logs in with ssh on your network (or your tailnet address) using a key."
            .into(),
        target,
        here,
        there: there_steps,
        problem,
    }
}

fn tailscale_way(
    os: Os,
    present: &dyn Fn(&str) -> bool,
    user: &str,
    ts: Option<&Tailnet>,
    project: &str,
) -> Way {
    let target = ts.map_or(String::new(), |t| format!("{user}@{}", t.name));
    let mut here = Vec::new();
    let mut problem = None;
    if os == Os::Windows {
        problem = Some(
            "Tailscale SSH cannot serve a Windows computer. Use Over ssh with this computer's tailnet address instead."
                .to_string(),
        );
    } else if !present("tailscale") && ts.is_none() {
        problem = Some("Tailscale is not installed on this computer.".to_string());
        here.push(note(
            "tailscale-install",
            "Install Tailscale",
            "Install it from tailscale.com/download, sign in, then come back here.",
        ));
    } else {
        here.push(admin(
            "tailscale-ssh",
            "Turn on Tailscale SSH (once)",
            "tailscale set --ssh".into(),
            Some(if os == Os::Macos {
                "Needs the open-source tailscaled; the Tailscale app from the App Store cannot serve SSH."
            } else {
                "Your tailnet's access rules must allow SSH; the default rules let your own devices in."
            }),
        ));
        if ts.is_none() {
            problem =
                Some("Tailscale is not running or not signed in on this computer.".to_string());
        }
    }
    let there_steps = if target.is_empty() || os == Os::Windows {
        Vec::new()
    } else {
        connect_steps(&target, project)
    };
    Way {
        key: "tailscale".into(),
        title: "Over Tailscale SSH".into(),
        about: "Only your own devices on your tailnet can log in; Tailscale handles the keys."
            .into(),
        target,
        here,
        there: there_steps,
        problem,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ifaces() -> Vec<Iface> {
        vec![
            Iface {
                name: "tailscale0".into(),
                ip: "100.88.1.2".into(),
                kind: "tailscale".into(),
            },
            Iface {
                name: "eth0".into(),
                ip: "192.168.1.20".into(),
                kind: "private".into(),
            },
        ]
    }

    fn tailnet() -> Tailnet {
        Tailnet {
            name: "devai.tail1.ts.net".into(),
            ips: vec!["100.88.1.2".into()],
        }
    }

    fn cmds(v: &[Cmd]) -> Vec<&str> {
        v.iter().map(|c| c.command.as_str()).collect()
    }

    #[test]
    fn a_project_is_written_from_the_home_folder() {
        assert_eq!(
            project_spec(Some("/home/a/src/app"), Some("/home/a")),
            "~/src/app"
        );
        assert_eq!(
            project_spec(Some(r"C:\Users\a\app"), Some(r"C:\Users\a")),
            "~/app"
        );
        assert_eq!(project_spec(Some("/srv/app"), Some("/home/a")), "/srv/app");
        assert_eq!(project_spec(None, Some("/home/a")), "~/your-project");
    }

    #[test]
    fn linux_turns_on_ssh_and_tailscale_ssh_and_fills_in_the_address() {
        let all = |_: &str| true;
        let w = ways(
            Os::Linux,
            &all,
            "speck",
            Some(&tailnet()),
            &ifaces(),
            &[],
            "~/app",
        );
        assert_eq!(w.len(), 2);
        let ssh = &w[0];
        assert_eq!(ssh.target, "speck@192.168.1.20");
        assert!(cmds(&ssh.here).contains(&"ufw allow 22/tcp"));
        assert!(ssh.here.iter().all(|c| c.admin || c.command.is_empty()));
        assert_eq!(
            cmds(&ssh.there),
            vec![
                "ssh-copy-id speck@192.168.1.20",
                "prism remote check speck@192.168.1.20",
                "prism remote add speck@192.168.1.20:~/app"
            ]
        );
        assert!(ssh.there.iter().all(|c| c.id.starts_with("there-")));
        let ts = &w[1];
        assert_eq!(cmds(&ts.here), vec!["tailscale set --ssh"]);
        assert!(ts.here[0].admin);
        assert_eq!(
            cmds(&ts.there),
            vec![
                "prism remote check speck@devai.tail1.ts.net",
                "prism remote add speck@devai.tail1.ts.net:~/app"
            ]
        );
        assert!(ts.problem.is_none());
    }

    #[test]
    fn a_missing_ssh_server_is_installed_first() {
        let only_apt = |p: &str| p == "apt-get";
        let w = ways(Os::Linux, &only_apt, "a", None, &ifaces(), &[], "~/app");
        if !std::path::Path::new("/usr/sbin/sshd").is_file() {
            assert_eq!(w[0].here[0].command, "apt-get install -y openssh-server");
        }
        assert!(w[1].problem.as_deref().unwrap().contains("not installed"));
        assert!(w[1].there.is_empty());
    }

    #[test]
    fn macos_and_windows_have_their_own_commands() {
        let all = |_: &str| true;
        let mac = ways(
            Os::Macos,
            &all,
            "a",
            Some(&tailnet()),
            &ifaces(),
            &[],
            "~/x",
        );
        assert_eq!(cmds(&mac[0].here), vec!["systemsetup -setremotelogin on"]);
        assert_eq!(cmds(&mac[1].here), vec!["tailscale set --ssh"]);
        let win = ways(
            Os::Windows,
            &all,
            "a",
            Some(&tailnet()),
            &ifaces(),
            &[],
            "~/x",
        );
        assert!(win[0].here[0].command.contains("OpenSSH.Server"));
        assert!(win[0].here[0].admin);
        // No ssh-copy-id towards Windows: a note says where the key goes.
        assert!(win[0].there[0].command.is_empty());
        assert!(win[1].problem.as_deref().unwrap().contains("Windows"));
        assert!(win[1].here.is_empty() && win[1].there.is_empty());
    }

    #[test]
    fn no_command_ever_says_sudo() {
        let all = |_: &str| true;
        for os in [Os::Linux, Os::Macos, Os::Windows] {
            for w in ways(os, &all, "a", Some(&tailnet()), &ifaces(), &[], "~/x") {
                for c in w.here.iter().chain(&w.there) {
                    assert!(!c.command.contains("sudo"), "{}", c.command);
                }
            }
        }
    }
}
