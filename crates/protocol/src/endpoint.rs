//! The private directories, files and locks that the engine and its clients find each other with.

use std::env;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, Metadata, TryLockError};
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The longest path that Linux accepts for a socket, in bytes. The address has 108 bytes and the
/// last one is a zero.
const MAX_SOCKET_PATH: usize = 107;

/// The reason that a directory cannot hold the files of the engine.
#[derive(Debug, thiserror::Error)]
pub enum DirectoryError {
    /// The path depends on the working directory, which is different for each client.
    #[error("the path {0:?} is not absolute")]
    NotAbsolute(PathBuf),
    /// The user has no directory for sockets.
    #[error("there is no runtime directory. Set XDG_RUNTIME_DIR, or create {0:?}")]
    NoRuntimeDirectory(PathBuf),
    /// The user has no home directory.
    #[error("there is no data directory. Set XDG_DATA_HOME or HOME")]
    NoDataDirectory,
    /// The operating system refuses a socket with this path.
    #[error("the socket path {0:?} is longer than {MAX_SOCKET_PATH} bytes")]
    SocketPathTooLong(PathBuf),
    /// A file or a symbolic link has the name of the directory.
    #[error("{0:?} is not a directory. Remove it, or select a different path")]
    NotDirectory(PathBuf),
    /// A different user can change the content of the directory.
    #[error(
        "{path:?} belongs to the user ID {owner} and not to this user. Select a different path"
    )]
    WrongOwner {
        /// The directory.
        path: PathBuf,
        /// The user ID of its owner.
        owner: u32,
    },
    /// Other users can open the directory.
    #[error("{path:?} has the mode {mode:o}, which lets other users in. Set its mode to 700")]
    TooOpen {
        /// The directory.
        path: PathBuf,
        /// Its permission bits.
        mode: u32,
    },
    /// The operating system refused to create or read the directory.
    #[error("cannot use the directory {path:?}")]
    Io {
        /// The directory.
        path: PathBuf,
        /// The error from the operating system.
        source: io::Error,
    },
}

/// The directories of one engine. Clients with equal directories use the same engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directories {
    /// Holds the socket, the locks and the secret of the engine that runs now.
    runtime: PathBuf,
    /// Holds what must survive a restart.
    data: PathBuf,
}

impl Directories {
    /// Uses two given directories.
    ///
    /// # Errors
    ///
    /// Returns an error when a path is not absolute, or too long for a socket.
    pub fn new(
        runtime: impl Into<PathBuf>,
        data: impl Into<PathBuf>,
    ) -> Result<Self, DirectoryError> {
        let [runtime, data] = [runtime.into(), data.into()].map(|path| {
            if !path.is_absolute() {
                return Err(DirectoryError::NotAbsolute(path));
            }
            // This removes a `/` at the end. With it, a check of a symbolic link reads the target
            // of the link instead.
            Ok(path.components().collect::<PathBuf>())
        });
        let directories = Self {
            runtime: runtime?,
            data: data?,
        };
        let socket = directories.socket();
        if socket.as_os_str().as_bytes().len() > MAX_SOCKET_PATH {
            return Err(DirectoryError::SocketPathTooLong(socket));
        }
        Ok(directories)
    }

    /// Finds the directories of the current user, as the XDG Base Directory Specification says.
    ///
    /// An MCP client often starts its servers with an empty environment. `/run/user` and the user
    /// database then give the same result as the variables of a login session.
    ///
    /// # Errors
    ///
    /// Returns an error when the user has no runtime directory or no home directory.
    pub fn from_environment() -> Result<Self, DirectoryError> {
        let run_user = Path::new("/run/user").join(effective_uid().to_string());
        // `env::home_dir` reads `HOME`, and then the user database.
        Self::resolve(|name| env::var_os(name), run_user, env::home_dir())
    }

    /// Selects the directories. The parameters replace the real environment in tests.
    fn resolve(
        variable: impl Fn(&str) -> Option<OsString>,
        run_user: PathBuf,
        home: Option<PathBuf>,
    ) -> Result<Self, DirectoryError> {
        // The specification says to ignore a relative path.
        let absolute = |path: &PathBuf| path.is_absolute();
        let variable = |name| variable(name).map(PathBuf::from).filter(absolute);

        let runtime = [variable("XDG_RUNTIME_DIR"), Some(run_user.clone())]
            .into_iter()
            .flatten()
            .find(|path| path.is_dir())
            .ok_or(DirectoryError::NoRuntimeDirectory(run_user))?;
        let data = variable("XDG_DATA_HOME")
            .or_else(|| Some(home.filter(absolute)?.join(".local/share")))
            .ok_or(DirectoryError::NoDataDirectory)?;
        Self::new(runtime.join("overclock"), data.join("overclock"))
    }

    /// Creates each directory that is absent, and makes sure that only this user can open them.
    ///
    /// The function never changes an existing directory.
    ///
    /// # Errors
    ///
    /// Returns an error for a directory that other users can open or change.
    pub fn create(&self) -> Result<(), DirectoryError> {
        create_private(&self.runtime, effective_uid())?;
        create_private(&self.data, effective_uid())
    }

    /// Returns the directory for the files of the engine that runs now.
    pub(crate) fn runtime(&self) -> &Path {
        &self.runtime
    }

    /// Returns the path of the lock that a client holds while it starts an engine.
    pub(crate) fn startup_lock(&self) -> PathBuf {
        self.runtime.join("startup.lock")
    }

    /// Returns the path of the log of an engine that a client started.
    pub(crate) fn log(&self) -> PathBuf {
        self.runtime.join("engine.log")
    }

    /// Returns the directory for data that must survive a restart.
    pub fn data(&self) -> &Path {
        &self.data
    }

    /// Returns the path of the socket.
    pub fn socket(&self) -> PathBuf {
        self.runtime.join("engine.sock")
    }

    /// Returns the path of the lock that an engine holds until it exits.
    pub fn engine_lock(&self) -> PathBuf {
        self.runtime.join("engine.lock")
    }

    /// Returns the path of the management secret. Each run of the engine writes a new one.
    pub fn management_secret(&self) -> PathBuf {
        self.runtime.join("management.secret")
    }
}

/// Returns the user ID that the operating system uses for the permissions of this process.
pub fn effective_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Creates the directory if it is absent, and then checks it.
fn create_private(path: &Path, owner: u32) -> Result<(), DirectoryError> {
    // `symlink_metadata` describes a link itself. `metadata` follows the link.
    let metadata = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .and_then(|()| fs::symlink_metadata(path)),
        other => other,
    };
    let metadata = metadata.map_err(|source| DirectoryError::Io {
        path: path.to_owned(),
        source,
    })?;
    check_private(path, &metadata, owner)
}

/// Refuses everything that is not a directory of `owner` without access for other users.
fn check_private(path: &Path, metadata: &Metadata, owner: u32) -> Result<(), DirectoryError> {
    let path = path.to_owned();
    // The low nine bits are the permissions: three for the owner, the group and all others.
    let mode = metadata.permissions().mode() & 0o777;
    if !metadata.is_dir() {
        Err(DirectoryError::NotDirectory(path))
    } else if metadata.uid() != owner {
        let owner = metadata.uid();
        Err(DirectoryError::WrongOwner { path, owner })
    } else if mode & 0o077 != 0 {
        Err(DirectoryError::TooOpen { path, mode })
    } else {
        Ok(())
    }
}

/// An exclusive lock. The operating system releases it when the process ends, also after a crash.
///
/// Nobody deletes the file. If one process deleted it, two others could each lock a different file
/// with the same name.
#[derive(Debug)]
pub struct LockFile {
    /// The open file. The lock ends when this field is dropped, which closes the file.
    _file: File,
}

impl LockFile {
    /// Takes the lock, or returns `None` when a different holder has it. It never waits.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be opened or locked.
    pub fn try_acquire(path: &Path) -> io::Result<Option<Self>> {
        let file = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// Creates a directory with a mode that the umask does not change.
    fn directory(path: PathBuf, mode: u32) -> PathBuf {
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn only_a_private_directory_of_the_user_is_accepted() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let uid = effective_uid();

        let absent = root.join("a/b");
        create_private(&absent, uid).expect("an absent directory");
        for created in [&root.join("a"), &absent] {
            assert_eq!(fs::metadata(created).unwrap().mode() & 0o777, 0o700);
        }
        create_private(&absent, uid).expect("an existing private directory");

        let other = create_private(&absent, uid + 1);
        assert!(matches!(other, Err(DirectoryError::WrongOwner { owner, .. }) if owner == uid));

        for mode in [0o755, 0o710, 0o701, 0o720] {
            let open = directory(root.join(format!("{mode:o}")), mode);
            let result = create_private(&open, uid);
            assert!(
                matches!(result, Err(DirectoryError::TooOpen { mode: found, .. }) if found == mode)
            );
            let unchanged = fs::metadata(&open).unwrap().mode() & 0o777;
            assert_eq!(unchanged, mode, "the check must not repair the mode");
        }

        fs::write(root.join("file"), "").unwrap();
        symlink(&absent, root.join("link")).unwrap();
        symlink(root.join("nothing"), root.join("dangling")).unwrap();
        for name in ["file", "link", "dangling"] {
            // The `/` at the end must not hide the link.
            let path = format!("{}/", root.join(name).display());
            let directories = Directories::new(&path, &absent).unwrap();
            let result = directories.create();
            assert!(
                matches!(result, Err(DirectoryError::NotDirectory(_))),
                "{name}: {result:?}"
            );
        }
    }

    #[test]
    fn a_lock_has_one_holder_and_its_file_stays() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.lock");
        let acquire = || LockFile::try_acquire(&path).unwrap();

        let holder = acquire().expect("the first holder");
        assert!(acquire().is_none(), "the lock has a holder");
        let inode = fs::metadata(&path).unwrap().ino();

        drop(holder);
        // The same file proves that nobody replaced it.
        let _next = acquire().expect("the lock is free");
        let metadata = fs::metadata(&path).unwrap();
        assert_eq!(metadata.ino(), inode);
        assert_eq!(
            metadata.mode() & 0o077,
            0,
            "only the user can open the file"
        );
    }

    #[test]
    fn the_environment_selects_the_directories() {
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name);
        let xdg = directory(at("xdg"), 0o700);
        let run_user = directory(at("run"), 0o700);
        // Each case has `XDG_RUNTIME_DIR`, `XDG_DATA_HOME` and the home directory.
        let resolve = |runtime: Option<&Path>, data: Option<&Path>, home: Option<&Path>| {
            let variable = |name: &str| match name {
                "XDG_RUNTIME_DIR" => runtime.map(OsString::from),
                "XDG_DATA_HOME" => data.map(OsString::from),
                _ => panic!("unexpected variable {name}"),
            };
            Directories::resolve(variable, run_user.clone(), home.map(Path::to_owned))
        };
        let home = &at("home");
        let expected = |runtime: &Path, data: PathBuf| {
            Directories::new(runtime.join("overclock"), data.join("overclock")).unwrap()
        };

        let data = at("data");
        let all = resolve(Some(&xdg), Some(&data), Some(home)).unwrap();
        assert_eq!(all, expected(&xdg, data));
        let fallback = expected(&run_user, home.join(".local/share"));
        for ignored in [None, Some(Path::new("relative")), Some(Path::new(""))] {
            assert_eq!(resolve(ignored, ignored, Some(home)).unwrap(), fallback);
        }
        let absent = resolve(Some(&at("absent")), None, Some(home)).unwrap();
        assert_eq!(absent, fallback);
        let homeless = resolve(None, None, None);
        assert!(matches!(homeless, Err(DirectoryError::NoDataDirectory)));
        let no_runtime = Directories::resolve(|_| None, at("absent"), Some(home.clone()));
        assert!(matches!(
            no_runtime,
            Err(DirectoryError::NoRuntimeDirectory(_))
        ));
    }

    #[test]
    fn a_path_that_cannot_hold_a_socket_is_refused() {
        // `/` and `/engine.sock` take 13 of the bytes.
        let runtime = |length: usize| format!("/{}", "a".repeat(length - 13));
        assert!(Directories::new(runtime(MAX_SOCKET_PATH), "/data").is_ok());
        let long = Directories::new(runtime(MAX_SOCKET_PATH + 1), "/data");
        assert!(matches!(long, Err(DirectoryError::SocketPathTooLong(_))));
        for (runtime, data) in [("run", "/data"), ("/run", "data")] {
            let relative = Directories::new(runtime, data);
            assert!(matches!(relative, Err(DirectoryError::NotAbsolute(_))));
        }
    }
}
