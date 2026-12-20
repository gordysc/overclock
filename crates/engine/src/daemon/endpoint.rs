//! The socket and the management secret of a running engine.

use std::fs::{self, File, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use overclock_protocol::endpoint::Directories;
use overclock_protocol::ids::Secret;
use tokio::net::{UnixListener, UnixSocket, UnixStream};

use super::StartError;

/// The number of clients that the operating system keeps in line before the engine accepts them.
const BACKLOG: u32 = 128;

/// The socket that clients connect to.
///
/// Only the holder of the engine lock can have this value, and it must drop it before the lock. An
/// old engine can therefore never remove the socket of a new one.
pub(super) struct Endpoint {
    /// Removes the file. Fields drop from top to bottom, so the path goes before the listener and a
    /// client never finds a path without an engine.
    _file: SocketFile,
    /// Accepts the clients.
    pub(super) listener: UnixListener,
}

/// The path of a bound socket. The file disappears when the value is dropped.
struct SocketFile(PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        // A destructor cannot return an error. The next engine removes a file that stays.
        let _ = fs::remove_file(&self.0);
    }
}

impl Endpoint {
    /// Replaces a stale socket, writes a new secret and starts to listen.
    ///
    /// The caller must hold the engine lock. `owner` is the user that all files must belong to.
    pub(super) async fn open(
        directories: &Directories,
        secret: &Secret,
        owner: u32,
    ) -> Result<Self, StartError> {
        let path = directories.socket();
        remove_stale_socket(&path, owner).await?;
        // A client reads the secret after it connects, so the file must be ready before the socket.
        write_secret(&directories.management_secret(), secret)?;

        let failed = |source| StartError::io("open the socket", &path, source);
        let socket = UnixSocket::new_stream().map_err(failed)?;
        socket.bind(&path).map_err(failed)?;
        let file = SocketFile(path.clone());
        // The umask selects the first mode. No client can connect before `listen`, so nobody can use
        // the socket with that mode.
        fs::set_permissions(&path, Permissions::from_mode(0o600)).map_err(failed)?;
        let listener = socket.listen(BACKLOG).map_err(failed)?;
        Ok(Self {
            _file: file,
            listener,
        })
    }
}

/// Removes the socket of an engine that crashed. Everything else stays, and is an error.
async fn remove_stale_socket(path: &Path, owner: u32) -> Result<(), StartError> {
    // `symlink_metadata` does not follow a link, so a link is not a socket here.
    let metadata = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        other => other.map_err(|source| StartError::io("read", path, source))?,
    };
    if !metadata.file_type().is_socket() || metadata.uid() != owner {
        return Err(StartError::NotOurSocket(path.to_owned()));
    }
    match UnixStream::connect(path).await {
        Ok(_) => Err(StartError::EngineRunning(path.to_owned())),
        Err(error) if error.kind() == ErrorKind::ConnectionRefused => {
            fs::remove_file(path).map_err(|source| StartError::io("remove", path, source))
        }
        Err(source) => Err(StartError::io("test the socket", path, source)),
    }
}

/// Writes the secret to a file that only this user can read.
///
/// The rename replaces the old file in one step. A client reads the old secret or the new one, and
/// never a part of one.
fn write_secret(path: &Path, secret: &Secret) -> Result<(), StartError> {
    let temporary = path.with_extension("new");
    let write = || {
        // A crash can leave the file. `create_new` then fails, and it also refuses a link.
        match fs::remove_file(&temporary) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(secret.expose().as_bytes())?;
        fs::rename(&temporary, path)
    };
    write().map_err(|source| StartError::io("write the secret to", path, source))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener as StdListener;

    use overclock_protocol::endpoint::effective_uid;

    use super::*;

    #[tokio::test]
    async fn only_a_stale_socket_of_the_user_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("engine.sock");
        let uid = effective_uid();

        remove_stale_socket(&path, uid).await.expect("no file");

        // The file of a socket stays after its process ends.
        drop(StdListener::bind(&path).unwrap());
        let foreign = remove_stale_socket(&path, uid + 1).await;
        assert!(matches!(foreign, Err(StartError::NotOurSocket(_))));
        assert!(path.exists(), "the socket of a different user must stay");
        remove_stale_socket(&path, uid).await.expect("a stale one");
        assert!(!path.exists());

        let live = StdListener::bind(&path).unwrap();
        let running = remove_stale_socket(&path, uid).await;
        assert!(matches!(running, Err(StartError::EngineRunning(_))));
        assert!(path.exists(), "the socket of a live engine must stay");

        // A link to a stale socket is also not ours.
        let target = root.path().join("target.sock");
        fs::rename(&path, &target).unwrap();
        drop(live);
        symlink(&target, &path).unwrap();
        let link = remove_stale_socket(&path, uid).await;
        assert!(matches!(link, Err(StartError::NotOurSocket(_))));
        assert!(fs::symlink_metadata(&path).is_ok() && target.exists());

        fs::remove_file(&path).unwrap();
        fs::write(&path, "data").unwrap();
        let file = remove_stale_socket(&path, uid).await;
        assert!(matches!(file, Err(StartError::NotOurSocket(_))));
        assert_eq!(fs::read(&path).unwrap(), b"data");
    }
}
