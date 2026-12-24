//! Control socket used by programs in terminal windows (`nexus7 open`, `browse`, ...).
use crate::backend::Waker;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub cmd: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default)]
    pub text: String,
}

pub struct Call {
    pub request: Request,
    pub reply: Sender<Reply>,
}

pub struct Server {
    pub calls: Receiver<Call>,
    path: PathBuf,
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from)
}

impl Server {
    /// Listens on a private socket and exports its path to child processes.
    pub fn start(wake: Waker) -> Result<Server> {
        let path = runtime_dir().join(format!("nexus7-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))?;
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        let (tx, calls) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, wake) = (tx.clone(), wake.clone());
                std::thread::spawn(move || {
                    let _ = serve(stream, &tx, &wake);
                });
            }
        });
        Ok(Server { calls, path })
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn serve(mut stream: UnixStream, tx: &Sender<Call>, wake: &Waker) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut line = String::new();
    BufReader::new(stream.try_clone()?).read_line(&mut line)?;
    let reply = match serde_json::from_str(&line) {
        Ok(request) => {
            let (back, answer) = mpsc::channel();
            tx.send(Call { request, reply: back })?;
            crate::request_redraw(wake);
            answer.recv()?
        }
        Err(e) => Reply { ok: false, text: format!("bad request: {e}") },
    };
    writeln!(stream, "{}", serde_json::to_string(&reply)?)?;
    Ok(())
}

/// The desktop this program runs in, or the most recently started one that still answers.
fn connect() -> Option<UnixStream> {
    if let Some(p) = std::env::var_os("NEXUS7_SOCKET") {
        return UnixStream::connect(p).ok();
    }
    let mut paths: Vec<PathBuf> = std::fs::read_dir(runtime_dir())
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("nexus7-")))
        .collect();
    paths.sort_by_key(|p| std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok()));
    // A desktop that was killed leaves its socket behind.
    paths.iter().find_map(|p| UnixStream::connect(p).ok())
}

/// Sends one command to the running desktop and returns its answer.
pub fn send(cmd: &str, args: Vec<String>) -> Result<String> {
    let mut s = connect().context("the Nexus-7 desktop is not running")?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    writeln!(s, "{}", serde_json::to_string(&Request { cmd: cmd.into(), args })?)?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).context("the desktop did not answer")?;
    let r: Reply = serde_json::from_str(&line).context("the desktop closed the connection")?;
    if !r.ok {
        bail!("{}", r.text);
    }
    Ok(r.text)
}
