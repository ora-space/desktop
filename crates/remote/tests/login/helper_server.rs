//! The server's side of the preparation and of the stream, played inside the test process. It runs
//! wherever the tests run, so Windows exercises the whole exchange through its own `ssh.exe`.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ora_remote_protocol::{
    Empty, Epoch, ErrorCode, Hello, HelloReply, HelperMessage, LogoutCleanup, Notification,
    ProtocolVersion, Ready, RecordId, RecordIdentity, RemoteError, RemotePath, Request, Response,
    ServerInfo, read_frame_async, write_frame_async,
};
use russh::Channel;
use russh::server::Msg;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// How the helper behaves after one login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behavior {
    Ready,
    /// Waits this long for the previous helper and then gives up.
    Busy(Duration),
    CannotLock,
    /// A login script never lets Ora's command run.
    Stuck,
}

/// What happens at each login; the last entry repeats.
#[derive(Clone)]
pub struct HelperPlan {
    behaviors: Arc<Mutex<VecDeque<Behavior>>>,
    uploads: Arc<Mutex<Vec<usize>>>,
    logins: Arc<Mutex<u32>>,
}

impl HelperPlan {
    pub fn new(behaviors: impl IntoIterator<Item = Behavior>) -> Self {
        Self {
            behaviors: Arc::new(Mutex::new(behaviors.into_iter().collect())),
            uploads: Arc::default(),
            logins: Arc::default(),
        }
    }

    /// Sizes of the programs that were uploaded.
    pub fn uploads(&self) -> Vec<usize> {
        self.uploads.lock().expect("uploads").clone()
    }

    /// How many logins got as far as running Ora's command.
    pub fn logins(&self) -> u32 {
        *self.logins.lock().expect("logins")
    }

    pub fn serve(&self, command: &str, channel: Channel<Msg>) {
        *self.logins.lock().expect("logins") += 1;
        let behavior = {
            let mut behaviors = self.behaviors.lock().expect("behaviors");
            let next = behaviors.front().copied().expect("a behavior");
            if behaviors.len() > 1 {
                behaviors.pop_front();
            }
            next
        };
        let start = command.find("ora").expect("a mark");
        let mark = command[start..start + 35].to_owned();
        let uploads = Arc::clone(&self.uploads);
        tokio::spawn(async move {
            let _ = play(channel, &mark, behavior, &uploads).await;
        });
    }
}

async fn play(
    channel: Channel<Msg>,
    mark: &str,
    behavior: Behavior,
    uploads: &Mutex<Vec<usize>>,
) -> std::io::Result<()> {
    let mut stream = BufReader::new(channel.into_stream());
    if behavior == Behavior::Stuck {
        stream.write_all(b"Choose a team:\n").await?;
        std::future::pending::<()>().await;
    }
    let greeting = format!("Welcome to the test\n\n{mark} system Linux x86_64\n");
    stream.write_all(greeting.as_bytes()).await?;
    let mut wanted = String::new();
    stream.read_line(&mut wanted).await?;
    let size = wanted.trim().rsplit(' ').next().unwrap_or_default();
    let size: usize = size.parse().map_err(std::io::Error::other)?;
    if uploads.lock().expect("uploads").is_empty() {
        stream
            .write_all(format!("{mark} upload\n").as_bytes())
            .await?;
        let mut program = vec![0; size];
        stream.read_exact(&mut program).await?;
        // Every byte value crosses the line, so a translated line end would show.
        assert!((0..=255).all(|byte: u8| program[usize::from(byte)] == byte));
        uploads.lock().expect("uploads").push(size);
    }
    stream
        .write_all(format!("{mark} ready\n").as_bytes())
        .await?;
    while let Ok(Some(request)) = read_frame_async::<Request>(&mut stream).await {
        let result = if request.method == "helper/hello" {
            let hello: Hello = serde_json::from_value(request.params)?;
            match behavior {
                Behavior::Busy(wait) => {
                    let waiting = HelperMessage::Notification(Notification::WaitingForTakeover);
                    write_frame_async(&mut stream, &waiting)
                        .await
                        .map_err(std::io::Error::other)?;
                    tokio::time::sleep(wait).await;
                    Ok(serde_json::to_value(HelloReply::TakeoverBusy)?)
                }
                Behavior::CannotLock => Err(RemoteError::new(ErrorCode::LockFailed, "no locks")),
                Behavior::Ready | Behavior::Stuck => Ok(serde_json::to_value(ready(&hello))?),
            }
        } else {
            Ok(serde_json::to_value(Empty {})?)
        };
        let leaving = request.method == "helper/shutdown";
        let response = HelperMessage::Response(Response {
            id: request.id,
            result,
        });
        write_frame_async(&mut stream, &response)
            .await
            .map_err(std::io::Error::other)?;
        if leaving {
            break;
        }
    }
    stream.shutdown().await
}

fn ready(hello: &Hello) -> HelloReply {
    let path = |path: &str| RemotePath::new(path).expect("path");
    HelloReply::Ready(Box::new(Ready {
        protocol: ProtocolVersion(1),
        epoch: Epoch::new(hello.known_epoch.value() + 1),
        record: RecordIdentity {
            id: RecordId::new("record").expect("id"),
            previous_epoch: hello.known_epoch,
        },
        server: ServerInfo {
            architecture: "x86_64".to_owned(),
            kernel: "6.8".to_owned(),
            user: "alice".to_owned(),
            home: path("/home/alice"),
            private_directory: path("/home/alice/.ora-remote"),
            shell: path("/bin/sh"),
            logout_cleanup: LogoutCleanup::EndsProcesses,
        },
    }))
}

/// A network between Ora and the server that can be cut.
pub struct Network {
    pub address: SocketAddr,
    up: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Network {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Network {
    pub async fn to(server: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let up = watch::Sender::new(true);
        let state = up.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut near, _)) = listener.accept().await {
                let mut state = state.subscribe();
                tokio::spawn(async move {
                    if !*state.borrow_and_update() {
                        return;
                    }
                    let mut far = TcpStream::connect(server).await.expect("server");
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
                        _ = state.wait_for(|up| !up) => {}
                    }
                });
            }
        });
        Self { address, up, task }
    }

    /// Ends every connection and lets no new one through.
    pub fn cut(&self) {
        self.up.send_replace(false);
    }

    pub fn restore(&self) {
        self.up.send_replace(true);
    }
}
