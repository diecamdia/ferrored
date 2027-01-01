//! El módulo `fs` de los nodos `function`, limitado a una carpeta.
//!
//! Aquí se resuelven las rutas y se tocan los ficheros; lo que ve el código del
//! usuario (`readFileSync`…) está en `fs.js`.
//!
//! Una ruta se recorre tramo a tramo desde la carpeta permitida, abriendo cada
//! subcarpeta desde la anterior y sin seguir enlaces simbólicos: un enlace se
//! lee y se recorre igual, así que solo vale si lleva a otro sitio de dentro. Lo
//! que se abre es lo que se ha mirado, sin un hueco en el que otro proceso
//! pueda cambiar un tramo por un enlace que salga.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use rquickjs::{Ctx, Exception, Function as JsFunction, Object as JsObject, Value as JsValue};
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;

use super::convert::{buffer, bytes_of};

const SOURCE: &str = include_str!("fs.js");

/// Enlaces simbólicos que se siguen en una ruta, los mismos que Linux.
const MAX_LINKS: usize = 40;

/// Abrir una carpeta solo para seguir desde ella: no pide permiso de lectura.
#[cfg(target_os = "linux")]
const PASS: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
#[cfg(not(target_os = "linux"))]
const PASS: OFlags = OFlags::DIRECTORY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// La carpeta de la que no se puede salir.
#[derive(Debug, Clone)]
pub struct FsRoot(Arc<Root>);

#[derive(Debug)]
struct Root {
    /// La ruta que se indicó, absoluta, y la real si pasa por enlaces: el código
    /// puede usar cualquiera de las dos.
    given: PathBuf,
    real: PathBuf,
    dir: OwnedFd,
}

/// Por qué no se ha podido hacer una operación.
#[derive(Debug)]
enum Failure {
    /// Se sale de la carpeta.
    Outside,
    /// El fichero no cabe en lo que puede ocupar el nodo.
    TooBig(u64),
    Os(Errno),
}

impl From<Errno> for Failure {
    fn from(e: Errno) -> Self {
        Failure::Os(e)
    }
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Failure::Os(Errno::from_io_error(&e).unwrap_or(Errno::IO))
    }
}

type Outcome<T> = std::result::Result<T, Failure>;

/// Dónde lleva una ruta: el último tramo y las carpetas abiertas hasta él.
struct Place<'a> {
    root: &'a Root,
    /// Las subcarpetas por las que se pasa, con su nombre.
    dirs: Vec<(OwnedFd, OsString)>,
    /// Sin nombre es la última de `dirs`, o la propia carpeta permitida.
    name: Option<OsString>,
}

impl Place<'_> {
    fn dir(&self) -> BorrowedFd<'_> {
        self.dirs
            .last()
            .map_or(self.root.dir.as_fd(), |(dir, _)| dir.as_fd())
    }

    /// El nombre, para lo que no se puede hacer con la carpeta permitida ni con
    /// una ruta que acaba en `..`.
    fn named(&self) -> Outcome<&OsStr> {
        self.name.as_deref().ok_or(Failure::Os(Errno::BUSY))
    }
}

/// Qué hacer con el último tramo de una ruta.
enum Last {
    /// Si es un enlace, ir a donde lleva.
    Follow,
    /// Dejarlo como está: se va a borrar o a cambiar de nombre.
    Keep,
    /// Es una carpeta más por la que pasar, y se crean las que falten.
    Create(Mode),
}

impl FsRoot {
    /// La carpeta tiene que existir ya.
    pub fn open(folder: impl AsRef<Path>) -> Result<Self> {
        let folder = folder.as_ref();
        let open = || -> std::io::Result<Root> {
            let real = folder.canonicalize()?;
            let flags = OFlags::DIRECTORY | OFlags::CLOEXEC;
            let dir = rustix::fs::open(&real, flags, Mode::empty())?;
            let given = std::path::absolute(folder)?;
            Ok(Root { given, real, dir })
        };
        let root = open().with_context(|| {
            format!(
                "no se puede usar la carpeta «{}» para el módulo fs",
                folder.display()
            )
        })?;
        Ok(FsRoot(Arc::new(root)))
    }
}

impl Root {
    /// Los tramos de una ruta desde la carpeta permitida. Una relativa parte
    /// de ella.
    fn parts(&self, path: &Path) -> Outcome<VecDeque<OsString>> {
        let inside = if path.is_absolute() {
            path.strip_prefix(&self.given)
                .or_else(|_| path.strip_prefix(&self.real))
                .map_err(|_| Failure::Outside)?
        } else {
            path
        };
        let parts = inside.components();
        Ok(parts
            .map(|part| part.as_os_str().to_os_string())
            .filter(|part| part != ".")
            .collect())
    }

    fn locate(&self, path: &str, last: &Last, made: &mut Option<PathBuf>) -> Outcome<Place<'_>> {
        if path.is_empty() {
            return Err(Errno::NOENT.into());
        }
        let mut place = Place {
            root: self,
            dirs: Vec::new(),
            name: None,
        };
        let mut parts = self.parts(Path::new(path))?;
        let absolute = Path::new(path).is_absolute();
        let mut links = 0;
        while let Some(part) = parts.pop_front() {
            if part == ".." {
                place.dirs.pop().ok_or(Failure::Outside)?;
                continue;
            }
            let is_last = parts.is_empty();
            let link = match last {
                Last::Keep if is_last => None,
                _ => link_at(place.dir(), &part)?,
            };
            if let Some(target) = link {
                links += 1;
                if links > MAX_LINKS {
                    return Err(Errno::LOOP.into());
                }
                if target.is_absolute() {
                    place.dirs.clear();
                }
                for part in self.parts(&target)?.into_iter().rev() {
                    parts.push_front(part);
                }
                continue;
            }
            if is_last && !matches!(last, Last::Create(_)) {
                place.name = Some(part);
                break;
            }
            if let Last::Create(mode) = last {
                match rustix::fs::mkdirat(place.dir(), &part, *mode) {
                    Ok(()) if made.is_none() => {
                        let above = place.dirs.iter().map(|(_, name)| name);
                        let path: PathBuf = above.chain([&part]).collect();
                        *made = Some(if absolute {
                            self.given.join(path)
                        } else {
                            path
                        });
                    }
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            let dir = rustix::fs::openat(place.dir(), &part, PASS, Mode::empty());
            let dir = dir.map_err(|e| match e {
                // Lo que falla es el final de la ruta, y ya había otra cosa.
                Errno::NOTDIR if is_last => Errno::EXIST,
                // Alguien lo acaba de cambiar por un enlace.
                Errno::LOOP | Errno::MLINK => Errno::NOTDIR,
                e => e,
            })?;
            place.dirs.push((dir, part));
        }
        Ok(place)
    }

    fn place(&self, path: &str, last: &Last) -> Outcome<Place<'_>> {
        let place = self.locate(path, last, &mut None)?;
        // Acaba en `/`: tiene que ser una carpeta, si es que hay algo.
        if let Some(name) = place.name.as_deref().filter(|_| wants_folder(path)) {
            let stat = rustix::fs::statat(place.dir(), name, AtFlags::SYMLINK_NOFOLLOW);
            if stat.is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) != FileType::Directory) {
                return Err(Errno::NOTDIR.into());
            }
        }
        Ok(place)
    }

    /// Abre un fichero corriente. Con `NONBLOCK` una tubería con nombre no deja
    /// el nodo esperando para siempre.
    fn file(&self, path: &str, flags: OFlags, mode: Mode) -> Outcome<File> {
        let place = self.place(path, &Last::Follow)?;
        let name = place.name.as_deref().ok_or(Errno::ISDIR)?;
        if flags.contains(OFlags::CREATE) && wants_folder(path) {
            return Err(Errno::ISDIR.into());
        }
        let flags = flags | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        let file = match rustix::fs::openat(place.dir(), name, flags, mode) {
            Ok(file) => File::from(file),
            Err(Errno::LOOP | Errno::MLINK) => return Err(Failure::Outside),
            Err(e) => return Err(e.into()),
        };
        let kind = file.metadata()?.file_type();
        match (kind.is_file(), kind.is_dir()) {
            (true, _) => Ok(file),
            (_, true) => Err(Errno::ISDIR.into()),
            _ => Err(Errno::INVAL.into()),
        }
    }

    fn read(&self, path: &str, max: u64) -> Outcome<Vec<u8>> {
        let file = self.file(path, OFlags::RDONLY, Mode::empty())?;
        let size = file.metadata()?.len();
        if size > max {
            return Err(Failure::TooBig(size));
        }
        let mut data = Vec::with_capacity(size as usize);
        // Puede crecer mientras se lee.
        file.take(max.saturating_add(1)).read_to_end(&mut data)?;
        if data.len() as u64 > max {
            return Err(Failure::TooBig(data.len() as u64));
        }
        Ok(data)
    }

    fn write(&self, path: &str, data: &[u8], how: &str, mode: u32, flush: bool) -> Outcome<()> {
        let mut flags = OFlags::WRONLY | OFlags::CREATE;
        flags |= match how.as_bytes()[0] {
            b'a' => OFlags::APPEND,
            _ => OFlags::empty(),
        };
        if how.ends_with('x') {
            flags |= OFlags::EXCL;
        }
        let mut file = self.file(path, flags, Mode::from_raw_mode(mode & 0o7777))?;
        if how.starts_with('w') {
            // Ahora, y no al abrir: ya se sabe que es un fichero corriente.
            file.set_len(0)?;
        }
        file.write_all(data)?;
        if flush {
            file.sync_all()?;
        }
        Ok(())
    }

    /// Los nombres de una carpeta, ordenados por sus bytes como en Node.js.
    fn list(&self, path: &str) -> Outcome<Vec<String>> {
        let place = self.place(path, &Last::Follow)?;
        let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let name = place.name.as_deref().unwrap_or(OsStr::new("."));
        let dir = rustix::fs::openat(place.dir(), name, flags, Mode::empty())?;
        let mut names = Vec::new();
        for entry in Dir::read_from(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                names.push(name.to_vec());
            }
        }
        names.sort_unstable();
        Ok(names
            .iter()
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect())
    }

    fn mkdir(&self, path: &str, recursive: bool, mode: u32) -> Outcome<Option<PathBuf>> {
        let mode = Mode::from_raw_mode(mode & 0o7777);
        let mut made = None;
        if recursive {
            self.locate(path, &Last::Create(mode), &mut made)?;
        } else {
            let place = self.place(path, &Last::Keep)?;
            let name = place.name.as_deref().ok_or(Errno::EXIST)?;
            rustix::fs::mkdirat(place.dir(), name, mode)?;
        }
        Ok(made)
    }

    fn rename(&self, from: &str, to: &str) -> Outcome<()> {
        let from = self.place(from, &Last::Keep)?;
        let to = self.place(to, &Last::Keep)?;
        rustix::fs::renameat(from.dir(), from.named()?, to.dir(), to.named()?)?;
        Ok(())
    }

    fn unlink(&self, path: &str) -> Outcome<()> {
        let place = self.place(path, &Last::Keep)?;
        rustix::fs::unlinkat(place.dir(), place.named()?, AtFlags::empty())?;
        Ok(())
    }

    fn stat(&self, path: &str) -> Outcome<std::fs::Metadata> {
        let place = self.place(path, &Last::Follow)?;
        let Some(name) = &place.name else {
            return Ok(File::from(place.dir().try_clone_to_owned()?).metadata()?);
        };
        #[cfg(target_os = "linux")]
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        #[cfg(not(target_os = "linux"))]
        let flags = OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = rustix::fs::openat(place.dir(), name, flags, Mode::empty())?;
        Ok(File::from(file).metadata()?)
    }
}

fn wants_folder(path: &str) -> bool {
    path.ends_with('/') || path.ends_with("/.")
}

/// A dónde lleva un enlace simbólico; `None` si no lo es o no hay nada.
fn link_at(dir: BorrowedFd<'_>, name: &OsStr) -> Outcome<Option<PathBuf>> {
    match rustix::fs::readlinkat(dir, name, Vec::new()) {
        Ok(target) => Ok(Some(OsString::from_vec(target.into_bytes()).into())),
        Err(Errno::INVAL | Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// El nombre de un error del sistema, como el `code` de Node.js, y qué
/// significa.
fn describe(e: Errno) -> (String, String) {
    let (code, text) = match e {
        Errno::NOENT => ("ENOENT", "no existe el fichero o la carpeta"),
        Errno::ACCESS => ("EACCES", "permiso denegado"),
        Errno::PERM => ("EPERM", "operación no permitida"),
        Errno::EXIST => ("EEXIST", "ya existe"),
        Errno::NOTDIR => ("ENOTDIR", "no es una carpeta"),
        Errno::ISDIR => ("EISDIR", "es una carpeta"),
        Errno::NOTEMPTY => ("ENOTEMPTY", "la carpeta no está vacía"),
        Errno::NOSPC => ("ENOSPC", "no queda sitio en el disco"),
        Errno::DQUOT => ("EDQUOT", "se ha agotado la cuota de disco"),
        Errno::ROFS => ("EROFS", "el sistema de ficheros es de solo lectura"),
        Errno::LOOP => ("ELOOP", "demasiados enlaces simbólicos"),
        Errno::NAMETOOLONG => ("ENAMETOOLONG", "el nombre es demasiado largo"),
        Errno::MFILE => ("EMFILE", "demasiados ficheros abiertos"),
        Errno::NFILE => ("ENFILE", "demasiados ficheros abiertos en el sistema"),
        Errno::XDEV => ("EXDEV", "está en otro sistema de ficheros"),
        Errno::BUSY => ("EBUSY", "está en uso"),
        Errno::INVAL => ("EINVAL", "no se puede hacer con este fichero"),
        Errno::NXIO => ("ENXIO", "no es un fichero corriente"),
        Errno::FBIG => ("EFBIG", "el fichero es demasiado grande"),
        Errno::IO => ("EIO", "error de lectura o escritura"),
        other => {
            let text = std::io::Error::from_raw_os_error(other.raw_os_error()).to_string();
            return ("UNKNOWN".into(), text);
        }
    };
    (code.into(), text.into())
}

/// El error de JavaScript, con lo que mira el código: `code`, `errno`,
/// `syscall`, `path` y `dest`.
fn throw(
    ctx: &Ctx<'_>,
    failure: Failure,
    call: &str,
    path: &str,
    dest: Option<&str>,
) -> rquickjs::Error {
    let (code, errno, text) = match failure {
        Failure::Os(e) => {
            let (code, text) = describe(e);
            (code, Some(-e.raw_os_error()), text)
        }
        Failure::Outside => {
            let text = "está fuera de la carpeta permitida con --function-fs";
            (
                "EACCES".into(),
                Some(-Errno::ACCESS.raw_os_error()),
                text.into(),
            )
        }
        Failure::TooBig(size) => {
            let text = format!("el fichero ocupa {size} bytes, más de lo que puede ocupar el nodo");
            ("ERR_FS_FILE_TOO_LARGE".into(), None, text)
        }
    };
    let to = dest.map(|dest| format!(" -> '{dest}'")).unwrap_or_default();
    let message = format!("{code}: {text}, {call} '{path}'{to}");
    let build = || -> rquickjs::Result<JsValue<'_>> {
        let error = Exception::from_message(ctx.clone(), &message)?;
        let object = error.as_object();
        if let Some(errno) = errno {
            object.set("errno", errno)?;
        }
        object.set("code", code)?;
        object.set("syscall", call)?;
        object.set("path", path)?;
        if let Some(dest) = dest {
            object.set("dest", dest)?;
        }
        Ok(error.into_value())
    };
    match build() {
        Ok(error) => ctx.throw(error),
        Err(e) => e,
    }
}

/// Hace una operación que puede tardar. El código del usuario espera, que para
/// eso es síncrona, pero los demás nodos que tenga este hilo pasan a otro. Con
/// un solo hilo no hay a dónde.
fn blocking<T>(run: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(run),
        _ => run(),
    }
}

/// El objeto `fs` que recibe la función. `max` es lo más que se lee de un
/// fichero.
pub(super) fn module<'js>(
    ctx: &Ctx<'js>,
    root: &FsRoot,
    max: Option<usize>,
) -> rquickjs::Result<JsValue<'js>> {
    let native = JsObject::new(ctx.clone())?;
    let max = max.map_or(u64::MAX, |max| max as u64);

    let fs = root.0.clone();
    let read = move |ctx: Ctx<'js>, path: String| match blocking(|| fs.read(&path, max)) {
        Ok(data) => buffer(&ctx, &data),
        Err(e @ Failure::Os(Errno::ISDIR)) => Err(throw(&ctx, e, "read", &path, None)),
        Err(e) => Err(throw(&ctx, e, "open", &path, None)),
    };
    native.set("read", JsFunction::new(ctx.clone(), read)?)?;

    let fs = root.0.clone();
    let write = move |ctx: Ctx<'js>,
                      path: String,
                      data: JsValue<'js>,
                      how: String,
                      mode: u32,
                      flush: bool| {
        let Some(data) = data.as_object().and_then(bytes_of) else {
            return Err(Exception::throw_type(&ctx, "se esperaban bytes"));
        };
        blocking(|| fs.write(&path, &data, &how, mode, flush))
            .map_err(|e| throw(&ctx, e, "open", &path, None))
    };
    native.set("write", JsFunction::new(ctx.clone(), write)?)?;

    let fs = root.0.clone();
    let list = move |ctx: Ctx<'js>, path: String| {
        blocking(|| fs.list(&path)).map_err(|e| throw(&ctx, e, "scandir", &path, None))
    };
    native.set("list", JsFunction::new(ctx.clone(), list)?)?;

    let fs = root.0.clone();
    let mkdir = move |ctx: Ctx<'js>, path: String, recursive: bool, mode: u32| {
        blocking(|| fs.mkdir(&path, recursive, mode))
            .map(|made| made.map(|path| path.to_string_lossy().into_owned()))
            .map_err(|e| throw(&ctx, e, "mkdir", &path, None))
    };
    native.set("mkdir", JsFunction::new(ctx.clone(), mkdir)?)?;

    let fs = root.0.clone();
    let rename = move |ctx: Ctx<'js>, from: String, to: String| {
        blocking(|| fs.rename(&from, &to))
            .map_err(|e| throw(&ctx, e, "rename", &from, Some(to.as_str())))
    };
    native.set("rename", JsFunction::new(ctx.clone(), rename)?)?;

    let fs = root.0.clone();
    let unlink = move |ctx: Ctx<'js>, path: String| {
        blocking(|| fs.unlink(&path)).map_err(|e| throw(&ctx, e, "unlink", &path, None))
    };
    native.set("unlink", JsFunction::new(ctx.clone(), unlink)?)?;

    let fs = root.0.clone();
    let stat = move |ctx: Ctx<'js>, path: String| {
        let meta = blocking(|| fs.stat(&path)).map_err(|e| throw(&ctx, e, "stat", &path, None))?;
        stats(&ctx, &meta)
    };
    native.set("stat", JsFunction::new(ctx.clone(), stat)?)?;

    let define: JsFunction = ctx.eval(SOURCE)?;
    define.call((native,))
}

fn stats<'js>(ctx: &Ctx<'js>, meta: &std::fs::Metadata) -> rquickjs::Result<JsObject<'js>> {
    let object = JsObject::new(ctx.clone())?;
    for (name, value) in [
        ("dev", meta.dev()),
        ("mode", meta.mode().into()),
        ("nlink", meta.nlink()),
        ("uid", meta.uid().into()),
        ("gid", meta.gid().into()),
        ("rdev", meta.rdev()),
        ("blksize", meta.blksize()),
        ("ino", meta.ino()),
        ("size", meta.size()),
        ("blocks", meta.blocks()),
    ] {
        object.set(name, value as f64)?;
    }
    let ms = |secs: i64, nanos: i64| secs as f64 * 1000.0 + nanos as f64 / 1e6;
    let changed = ms(meta.ctime(), meta.ctime_nsec());
    let born = meta
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(changed, |time| time.as_secs_f64() * 1000.0);
    object.set("atimeMs", ms(meta.atime(), meta.atime_nsec()))?;
    object.set("mtimeMs", ms(meta.mtime(), meta.mtime_nsec()))?;
    object.set("ctimeMs", changed)?;
    object.set("birthtimeMs", born)?;
    Ok(object)
}
