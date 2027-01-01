//! Reading a folder over NFS (version 3), without mounting it.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use bytes::BytesMut;
use nfs3_client::io::{AsyncRead, AsyncWrite};
use nfs3_client::net::Connector;
use nfs3_client::tokio::{TokioConnector, TokioIo};
use nfs3_client::{Nfs3Connection, Nfs3ConnectionBuilder};
use nfs3_types::nfs3::{self, Nfs3Option, Nfs3Result, filename3, ftype3, nfs_fh3};
use nfs3_types::rpc::{auth_unix, opaque_auth};
use nfs3_types::xdr_codec::Opaque;
use tokio::net::TcpStream;

/// The longest one answer may be. The library itself takes any length, as far as memory goes.
const LARGEST_ANSWER: usize = 4 << 20;
const PIECE: u32 = 1 << 20;
const PATIENCE: Duration = Duration::from_secs(30);
const MOST_FILES: usize = 50_000;
const MOST_FOLDERS: usize = 5_000;

struct Capped {
    io: TokioIo<TcpStream>,
    /// How much may still come before the next question.
    left: usize,
}

impl Capped {
    fn new(io: TokioIo<TcpStream>) -> Capped {
        Capped {
            io,
            left: LARGEST_ANSWER,
        }
    }

    fn take(&mut self, len: usize) -> io::Result<()> {
        self.left = self
            .left
            .checked_sub(len)
            .ok_or_else(|| io::Error::other("the answer is too long"))?;
        Ok(())
    }
}

impl AsyncRead for Capped {
    async fn async_read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.io.async_read(buf).await?;
        self.take(n)?;
        Ok(n)
    }

    async fn async_read_exact_buf(&mut self, buf: &mut BytesMut, len: usize) -> io::Result<()> {
        self.take(len)?;
        self.io.async_read_exact_buf(buf, len).await
    }
}

impl AsyncWrite for Capped {
    async fn async_write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.left = LARGEST_ANSWER;
        self.io.async_write(buf).await
    }
}

struct Tcp;

impl Connector for Tcp {
    type Connection = Capped;

    async fn connect(&self, addr: SocketAddr) -> io::Result<Capped> {
        Ok(Capped::new(TokioConnector.connect(addr).await?))
    }

    async fn connect_with_port(&self, addr: SocketAddr, local: u16) -> io::Result<Capped> {
        Ok(Capped::new(
            TokioConnector.connect_with_port(addr, local).await?,
        ))
    }
}

async fn soon<T, E>(what: impl Future<Output = Result<T, E>>) -> Result<T>
where
    E: std::error::Error + Send + Sync + 'static,
{
    Ok(tokio::time::timeout(PATIENCE, what)
        .await
        .map_err(|_| anyhow!("it stopped answering"))??)
}

fn good<T, E>(answer: Nfs3Result<T, E>) -> Result<T> {
    match answer {
        Nfs3Result::Ok(x) => Ok(x),
        Nfs3Result::Err((nfs3::nfsstat3::NFS3ERR_ACCES, _)) => bail!("it refused to show that"),
        Nfs3Result::Err(_) => bail!("it couldn't be read"),
    }
}

/// An open connection to one folder that a server shares.
pub struct Folder {
    conn: Nfs3Connection<Capped>,
}

impl Folder {
    pub async fn open(server: &str, export: &str) -> Result<Folder> {
        let found: Vec<IpAddr> = soon(tokio::net::lookup_host((server, 0)))
            .await
            .context("that name isn't known")?
            .map(|a| a.ip())
            .collect();
        let ip = found
            .iter()
            .find(|a| a.is_ipv4())
            .context("that name has no IPv4 address")?
            .to_string();
        let who = auth_unix::new(0, b"halos-nexus", 65534, 65534, vec![])?;
        let who = opaque_auth::auth_unix(&who)?;
        // Servers usually want to be called from a port below 1024, which a container allows.
        let mut low = true;
        loop {
            let mount = Nfs3ConnectionBuilder::new(Tcp, &ip, export)
                .connect_from_privileged_port(low)
                .credential(who.clone())
                .mount();
            let answer = tokio::time::timeout(PATIENCE, mount)
                .await
                .map_err(|_| anyhow!("nothing answers at that address"))?;
            match answer {
                Ok(conn) => return Ok(Folder { conn }),
                // Not allowed to use such a port here: any port, then.
                Err(nfs3_client::ConnectError::Io(e))
                    if low && e.kind() == io::ErrorKind::PermissionDenied =>
                {
                    low = false;
                }
                Err(nfs3_client::ConnectError::Mount(_)) => {
                    bail!(
                        "it doesn't share that folder with this computer. Check its list of who may"
                    )
                }
                Err(_) => bail!("nothing answers at that address as an NFS (version 3) server"),
            }
        }
    }

    async fn lookup(&mut self, dir: &nfs_fh3, name: &[u8]) -> Result<nfs3::LOOKUP3resok> {
        let args = nfs3::LOOKUP3args {
            what: nfs3::diropargs3 {
                dir: dir.clone(),
                name: filename3(Opaque::borrowed(name)),
            },
        };
        good(soon(self.conn.lookup(&args)).await?)
    }

    /// All files under the folder: path with `/`, and size. Links aren't followed.
    pub async fn list(&mut self) -> Result<HashMap<String, u64>> {
        let mut files = HashMap::new();
        let mut folders = vec![(String::new(), self.conn.root_nfs_fh3())];
        // Every folder found, waiting or not: a server can't pile them up.
        let mut found = 1;
        while let Some((path, dir)) = folders.pop() {
            let mut cookie = nfs3::cookie3::default();
            let mut cookieverf = nfs3::cookieverf3::default();
            loop {
                let args = nfs3::READDIRPLUS3args {
                    dir: dir.clone(),
                    cookie,
                    cookieverf,
                    dircount: 64 * 1024,
                    maxcount: 256 * 1024,
                };
                let page = good(soon(self.conn.readdirplus(&args)).await?)?;
                cookieverf = page.cookieverf;
                let eof = page.reply.eof;
                let entries = page.reply.entries.into_inner();
                // A page that doesn't go further would be asked for again without end.
                ensure!(
                    eof || entries.last().is_some_and(|e| e.cookie != cookie),
                    "it couldn't be read"
                );
                for e in entries {
                    cookie = e.cookie;
                    let Ok(name) = std::str::from_utf8(&e.name.0) else {
                        continue;
                    };
                    if matches!(name, "." | "..")
                        || name.contains('/')
                        || name.chars().any(char::is_control)
                    {
                        continue;
                    }
                    let at = if path.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{path}/{name}")
                    };
                    let (fh, attrs) = match (e.name_handle, e.name_attributes) {
                        (Nfs3Option::Some(fh), Nfs3Option::Some(a)) => (fh, a),
                        _ => {
                            let found = self.lookup(&dir, name.as_bytes()).await?;
                            let Nfs3Option::Some(a) = found.obj_attributes else {
                                continue;
                            };
                            (found.object, a)
                        }
                    };
                    match attrs.type_ {
                        ftype3::NF3DIR if at.len() <= 500 => {
                            found += 1;
                            ensure!(
                                found <= MOST_FOLDERS,
                                "it holds too many folders. Name one that holds only models"
                            );
                            folders.push((at, fh));
                        }
                        ftype3::NF3REG => {
                            files.insert(at, attrs.size);
                            ensure!(
                                files.len() <= MOST_FILES,
                                "it holds too many files. Name a folder that holds only models"
                            );
                        }
                        _ => {}
                    }
                }
                if eof {
                    break;
                }
            }
        }
        Ok(files)
    }

    /// The file at `path` under the folder.
    pub async fn file(mut self, path: &str) -> Result<File> {
        let mut at = self.conn.root_nfs_fh3();
        for part in path.split('/') {
            ensure!(!matches!(part, "" | "." | ".."), "that name can't be read");
            at = self.lookup(&at, part.as_bytes()).await?.object;
        }
        Ok(File {
            folder: self,
            at,
            offset: 0,
            done: false,
        })
    }
}

/// One file being read from its start.
pub struct File {
    folder: Folder,
    at: nfs_fh3,
    offset: u64,
    done: bool,
}

impl File {
    /// The next piece, empty at the end.
    pub async fn next(&mut self) -> Result<Vec<u8>> {
        if self.done {
            return Ok(Vec::new());
        }
        let args = nfs3::READ3args {
            file: self.at.clone(),
            offset: self.offset,
            count: PIECE,
        };
        let got = good(soon(self.folder.conn.read(&args)).await?)?;
        let data = got.data.to_vec();
        self.offset += data.len() as u64;
        self.done = got.eof || data.is_empty();
        Ok(data)
    }
}
