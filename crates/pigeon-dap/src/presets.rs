//! The four built-in debuggers: Python (debugpy), Go (Delve), Rust/C/C++
//! (CodeLLDB, or lldb-dap), JavaScript/TypeScript (js-debug).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::session::Adapter;

pub const LANGUAGES: &[&str] = &[
    "python",
    "go",
    "rust",
    "c",
    "cpp",
    "javascript",
    "typescript",
];

/// What the agent asked to debug.
#[derive(Clone, Debug, Default)]
pub struct Target {
    pub language: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub stop_on_entry: bool,
}

/// How to debug it.
#[derive(Debug)]
pub struct Plan {
    pub adapter: Adapter,
    pub adapter_id: String,
    pub launch: Value,
    /// The program shown to the user (resolved).
    pub program: String,
}

/// A debugger that isn't installed yet.
#[derive(Debug)]
pub struct Missing {
    pub name: &'static str,
    /// Command to install it (shell, no sudo), when there is one.
    pub install: Option<String>,
    pub note: &'static str,
}

/// Normalize what the model calls the language.
pub fn language(l: &str, program: &str) -> Option<&'static str> {
    let l = l.trim().to_lowercase();
    let by_name = match l.as_str() {
        "python" | "py" | "python3" => Some("python"),
        "go" | "golang" => Some("go"),
        "rust" | "rs" => Some("rust"),
        "c" => Some("c"),
        "c++" | "cpp" | "cxx" => Some("cpp"),
        "javascript" | "js" | "node" => Some("javascript"),
        "typescript" | "ts" => Some("typescript"),
        _ => None,
    };
    by_name.or_else(|| {
        let ext = Path::new(program).extension()?.to_str()?.to_lowercase();
        Some(match ext.as_str() {
            "py" => "python",
            "go" => "go",
            "rs" => "rust",
            "c" => "c",
            "cc" | "cpp" | "cxx" => "cpp",
            "js" | "mjs" | "cjs" => "javascript",
            "ts" | "mts" | "cts" => "typescript",
            _ => return None,
        })
    })
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn abs(cwd: &Path, p: &str) -> PathBuf {
    let p = PathBuf::from(p);
    let p = if p.is_absolute() { p } else { cwd.join(p) };
    // Drop `.` parts (`/x/.` → `/x`).
    p.components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect()
}

/// The Python that runs the user's code: an active virtualenv, else python3.
fn user_python(cwd: &Path) -> String {
    if let Ok(v) = std::env::var("VIRTUAL_ENV") {
        let p = Path::new(&v).join("bin/python");
        if p.is_file() {
            return p.display().to_string();
        }
    }
    for venv in [".venv", "venv"] {
        let p = cwd.join(venv).join("bin/python");
        if p.is_file() {
            return p.display().to_string();
        }
    }
    on_path("python3")
        .or_else(|| on_path("python"))
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "python3".into())
}

fn has_module(python: &str, module: &str) -> bool {
    std::process::Command::new(python)
        .args(["-c", &format!("import {module}")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn platform() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "x86_64") => "darwin-x64",
        ("macos", "aarch64") => "darwin-arm64",
        _ => return None,
    })
}

fn sh_quote(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', r"'\''"))
}

pub fn python_install(adapters: &Path) -> String {
    let venv = adapters.join("debugpy");
    format!(
        "python3 -m venv {v} && {v}/bin/python -m pip install --quiet debugpy",
        v = sh_quote(&venv)
    )
}

pub fn codelldb_install(adapters: &Path) -> Option<String> {
    let plat = platform()?;
    let dir = adapters.join("codelldb");
    let vsix = adapters.join("codelldb.vsix");
    Some(format!(
        "mkdir -p {a} && curl -fsSL -o {x} https://github.com/vadimcn/codelldb/releases/latest/download/codelldb-{plat}.vsix && rm -rf {d} && python3 -m zipfile -e {x} {d} && rm {x} && chmod -R u+x {d}/extension/adapter {d}/extension/lldb/bin",
        a = sh_quote(adapters),
        x = sh_quote(&vsix),
        d = sh_quote(&dir),
    ))
}

pub fn js_install(adapters: &Path) -> String {
    format!(
        "mkdir -p {a} && curl -fsSL \"$(curl -fsSL https://api.github.com/repos/microsoft/vscode-js-debug/releases/latest | python3 -c \"import json,sys; print(next(a['browser_download_url'] for a in json.load(sys.stdin)['assets'] if a['name'].startswith('js-debug-dap')))\")\" | tar -xz -C {a}",
        a = sh_quote(adapters)
    )
}

/// Delve supports about three Go releases, so pick the one made for this Go
/// (Delve 1.N for Go 1.N-2 and newer), falling back to the latest.
pub fn delve_install() -> String {
    let minor = std::process::Command::new("go")
        .arg("version")
        .output()
        .ok()
        .and_then(|o| {
            let v = String::from_utf8_lossy(&o.stdout).to_string();
            let rest = v.split(" go1.").nth(1)?.to_string();
            rest.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u32>()
                .ok()
        });
    let latest = "go install github.com/go-delve/delve/cmd/dlv@latest";
    match minor {
        Some(m) => format!(
            "go install github.com/go-delve/delve/cmd/dlv@v1.{} || {latest}",
            m + 2
        ),
        None => latest.into(),
    }
}

fn dlv() -> Option<PathBuf> {
    on_path("dlv").or_else(|| {
        let gopath = std::process::Command::new("go")
            .args(["env", "GOPATH"])
            .output()
            .ok()?;
        let p = PathBuf::from(String::from_utf8_lossy(&gopath.stdout).trim()).join("bin/dlv");
        p.is_file().then_some(p)
    })
}

/// Choose the adapter and launch arguments, or say what's missing.
/// `program` for Rust must already be a built executable (see `cargo_build`).
pub fn plan(t: &Target, adapters: &Path) -> Result<Plan, Missing> {
    let env: Value = t
        .env
        .iter()
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let program = abs(&t.cwd, &t.program);
    let shown = program.display().to_string();
    match t.language.as_str() {
        "python" => {
            let user = user_python(&t.cwd);
            let ours = adapters.join("debugpy/bin/python");
            let adapter_python = if has_module(&user, "debugpy") {
                user.clone()
            } else if ours.is_file() {
                ours.display().to_string()
            } else {
                return Err(Missing {
                    name: "debugpy",
                    install: Some(python_install(adapters)),
                    note: "",
                });
            };
            Ok(Plan {
                adapter: Adapter::Stdio {
                    command: adapter_python,
                    args: vec!["-m".into(), "debugpy.adapter".into()],
                    cwd: t.cwd.clone(),
                },
                adapter_id: "debugpy".into(),
                launch: json!({
                    "type": "python", "request": "launch", "name": "Pigeon",
                    "program": shown, "args": t.args, "cwd": t.cwd, "env": env,
                    "python": user, "justMyCode": true, "stopOnEntry": t.stop_on_entry,
                    "console": "internalConsole", "redirectOutput": true,
                }),
                program: shown,
            })
        }
        "go" => {
            let Some(dlv) = dlv() else {
                let install = on_path("go").map(|_| delve_install());
                return Err(Missing {
                    name: "Delve (dlv)",
                    install,
                    note: "Delve needs Go installed",
                });
            };
            Ok(Plan {
                adapter: Adapter::Tcp {
                    command: dlv.display().to_string(),
                    args: vec!["dap".into(), "--listen=127.0.0.1:0".into()],
                    cwd: t.cwd.clone(),
                    port: None,
                    port_line: Some("listening at".into()),
                },
                adapter_id: "go".into(),
                launch: json!({
                    "type": "go", "request": "launch", "name": "Pigeon", "mode": "debug", "outputMode": "remote",
                    "program": shown, "args": t.args, "cwd": t.cwd, "env": env, "stopOnEntry": t.stop_on_entry,
                }),
                program: shown,
            })
        }
        "rust" | "c" | "cpp" => {
            let codelldb = adapters.join("codelldb/extension/adapter/codelldb");
            let langs = if t.language == "rust" {
                json!(["rust"])
            } else {
                json!([])
            };
            if codelldb.is_file() {
                return Ok(Plan {
                    adapter: Adapter::Stdio {
                        command: codelldb.display().to_string(),
                        args: vec![],
                        cwd: t.cwd.clone(),
                    },
                    adapter_id: "lldb".into(),
                    launch: json!({
                        "type": "lldb", "request": "launch", "name": "Pigeon",
                        "program": shown, "args": t.args, "cwd": t.cwd, "env": env,
                        "stopOnEntry": t.stop_on_entry, "terminal": "console", "sourceLanguages": langs,
                    }),
                    program: shown,
                });
            }
            let lldb_dap = [
                "lldb-dap",
                "lldb-dap-20",
                "lldb-dap-19",
                "lldb-dap-18",
                "lldb-vscode",
            ]
            .iter()
            .find_map(|n| on_path(n));
            if let Some(l) = lldb_dap {
                let env_list: Vec<String> = t.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
                return Ok(Plan {
                    adapter: Adapter::Stdio {
                        command: l.display().to_string(),
                        args: vec![],
                        cwd: t.cwd.clone(),
                    },
                    adapter_id: "lldb-dap".into(),
                    launch: json!({
                        "request": "launch", "name": "Pigeon",
                        "program": shown, "args": t.args, "cwd": t.cwd, "env": env_list, "stopOnEntry": t.stop_on_entry,
                    }),
                    program: shown,
                });
            }
            Err(Missing {
                name: "CodeLLDB",
                install: codelldb_install(adapters),
                note: "no CodeLLDB build for this platform; install lldb-dap from your package manager",
            })
        }
        "javascript" | "typescript" => {
            let server = adapters.join("js-debug/src/dapDebugServer.js");
            if !server.is_file() {
                return Err(Missing {
                    name: "js-debug",
                    install: Some(js_install(adapters)),
                    note: "",
                });
            }
            let node = on_path("node")
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "node".into());
            let port = crate::session::free_port();
            Ok(Plan {
                adapter: Adapter::Tcp {
                    command: node.clone(),
                    args: vec![
                        server.display().to_string(),
                        port.to_string(),
                        "127.0.0.1".into(),
                    ],
                    cwd: t.cwd.clone(),
                    port: None,
                    port_line: Some("listening at".into()),
                },
                adapter_id: "pwa-node".into(),
                launch: json!({
                    "type": "pwa-node", "request": "launch", "name": "Pigeon",
                    "program": shown, "args": t.args, "cwd": t.cwd, "env": env,
                    "runtimeExecutable": node, "sourceMaps": true, "stopOnEntry": t.stop_on_entry,
                    "outFiles": [format!("{}/**/*.js", t.cwd.display()), "!**/node_modules/**"],
                    "console": "internalConsole", "outputCapture": "std",
                }),
                program: shown,
            })
        }
        other => Err(Missing {
            name: "debugger",
            install: None,
            note: if other.is_empty() {
                "say which language"
            } else {
                "unsupported language"
            },
        }),
    }
}

/// For Rust: when `program` is a Cargo project (a folder with Cargo.toml, a
/// .rs file inside one, or empty), build it and return the executable.
/// `bin` picks one of several binaries. Returns None when `program` is already an executable.
pub async fn cargo_build(
    cwd: &Path,
    program: &str,
    bin: Option<&str>,
) -> anyhow::Result<Option<PathBuf>> {
    let p = abs(cwd, if program.is_empty() { "." } else { program });
    if p.is_file() && p.extension().is_none_or(|e| e != "rs") {
        return Ok(None);
    }
    let start = if p.is_dir() {
        p.clone()
    } else {
        p.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| cwd.to_path_buf())
    };
    let Some(root) = start.ancestors().find(|d| d.join("Cargo.toml").is_file()) else {
        anyhow::bail!(
            "{} isn't an executable or part of a Cargo project",
            p.display()
        );
    };
    let mut c = tokio::process::Command::new("cargo");
    c.args(["build", "--message-format=json-render-diagnostics"])
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(b) = bin {
        c.args(["--bin", b]);
    }
    let out = tokio::time::timeout(std::time::Duration::from_secs(600), c.output())
        .await
        .map_err(|_| anyhow::anyhow!("cargo build took too long"))??;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(15).collect();
        anyhow::bail!(
            "cargo build failed:\n{}",
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
    }
    let exes: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| {
            m["reason"] == "compiler-artifact"
                && m["target"]["kind"]
                    .as_array()
                    .is_some_and(|k| k.iter().any(|x| x == "bin"))
        })
        .filter_map(|m| m["executable"].as_str().map(PathBuf::from))
        .collect();
    match exes.len() {
        0 => anyhow::bail!("cargo build produced no executable"),
        1 => Ok(exes.into_iter().next()),
        _ => anyhow::bail!(
            "this project has several binaries ({}); pass `bin`",
            exes.iter()
                .filter_map(|e| e.file_name()?.to_str().map(String::from))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        assert_eq!(language("Python", ""), Some("python"));
        assert_eq!(language("", "src/app.ts"), Some("typescript"));
        assert_eq!(language("golang", ""), Some("go"));
        assert_eq!(language("", "notes.txt"), None);
    }

    #[test]
    fn installs_need_no_admin_rights() {
        let a = Path::new("/home/u/.local/share/pigeon/adapters");
        for cmd in [
            python_install(a),
            js_install(a),
            codelldb_install(a).unwrap_or_default(),
            delve_install(),
        ] {
            assert!(pigeon_lsp::install::allowed(&cmd), "{cmd}");
        }
    }
}
