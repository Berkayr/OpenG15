use openg15_core::ipc::{self, Configuration, Live, Request};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

/// A service without hardware: real protocol and configuration, no controller.
pub struct FakeService {
    pub socket: PathBuf,
    pub data: Arc<Mutex<Configuration>>,
}

impl FakeService {
    pub fn start(dir: &Path, name: &str, data: Configuration) -> Self {
        let socket = dir.join(name);
        let listener = UnixListener::bind(&socket).unwrap();
        let data = Arc::new(Mutex::new(data));
        let shared = data.clone();
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let mut client = client.unwrap();
                let mut line = String::new();
                BufReader::new(&client).read_line(&mut line).unwrap();
                let mut data = shared.lock().unwrap();
                let reply = Request::parse(&line).and_then(|req| {
                    if let Some(reply) = data.list_reply(&req) {
                        return Ok(reply);
                    }
                    data.execute(req)?;
                    Ok(ipc::reply(data.settings, &Live::default()))
                });
                writeln!(client, "{}", reply.unwrap_or_else(|e| format!("err {e}"))).unwrap();
            }
        });
        Self { socket, data }
    }

    pub fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_openg15d"))
            .args(args)
            .arg("--socket")
            .arg(&self.socket)
            .output()
            .unwrap()
    }

    pub fn data(&self) -> Configuration {
        self.data.lock().unwrap().clone()
    }
}

pub fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("openg15-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
