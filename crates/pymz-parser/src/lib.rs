//! Package discovery and import resolution (ported from the Python
//! `packages.py` + `imports.py`; discovery walks the tree without ever
//! importing or executing source).

pub mod scan;

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use pymz_util::PymzError;
use pymz_util::Result;
pub use scan::FeatureIssue;
pub use scan::ImportRef;
pub use scan::ModuleScan;

/// Directories never scanned for package content (matches the Python
/// `EXCLUDED_DIRS`).
pub const EXCLUDED_DIRS: &[&str] = &[
    ".git", ".hg", ".svn", "__pycache__", "build", "dist", ".venv", "venv", ".tox", ".nox",
    ".mypy_cache", ".pytest_cache", ".ruff_cache", ".eggs", "node_modules", ".idea", ".vscode",
];

/// One discovered Python module.
#[derive(Debug, Clone)]
pub struct ModuleInfo {
    pub path: PathBuf,
    /// Path relative to the package root, including the root directory
    /// name (e.g. `mypackage/math/fast.py`).
    pub relpath: String,
    pub module: String,
    pub is_package: bool,
    pub name_valid: bool,
    pub scan: ModuleScan,
}

/// One discovered data file.
#[derive(Debug, Clone)]
pub struct DataFileInfo {
    pub path: PathBuf,
    /// Path relative to the package root (posix).
    pub relpath: String,
}

/// A discovered package (directory) or single module (file).
#[derive(Debug, Clone)]
pub struct Package {
    /// Package root: the directory or the single file.
    pub root: PathBuf,
    pub name: String,
    pub modules: Vec<ModuleInfo>,
    pub data_files: Vec<DataFileInfo>,
    pub has_root_init: bool,
}

impl Package {
    pub fn module_names(&self) -> BTreeSet<String> {
        self.modules.iter().map(|info| info.module.clone()).collect()
    }

    /// Namespace-package prefixes: dotted ancestors of modules that are
    /// not themselves modules.
    pub fn namespace_packages(&self) -> BTreeSet<String> {
        let known = self.module_names();
        let mut prefixes = BTreeSet::new();
        for name in &known {
            let parts: Vec<&str> = name.split('.').collect();
            for length in 1..parts.len() {
                let prefix = parts[..length].join(".");
                if !known.contains(&prefix) {
                    prefixes.insert(prefix);
                }
            }
        }
        prefixes
    }

    pub fn is_single_file(&self) -> bool {
        self.root.is_file()
    }
}

fn is_identifier(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let mut characters = text.chars();
    let first = characters.next().unwrap();
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn valid_components(dotted: &str) -> bool {
    !dotted.is_empty() && dotted.split('.').all(is_identifier)
}

fn excluded(part: &str) -> bool {
    EXCLUDED_DIRS.contains(&part)
}

/// Walk the package directory: (relative posix path, absolute path),
/// sorted, skipping excluded directories and hidden directories.
fn iter_source_files(root: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut stack = vec![root.to_path_buf()];
    let mut found = Vec::new();
    while let Some(directory) = stack.pop() {
        let entries = fs::read_dir(&directory)
            .map_err(|error| PymzError::new(format!("cannot read {}: {error}", directory.display())))?;
        for entry in entries.flatten() {
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => continue,
            };
            if file_type.is_dir() {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if excluded(&name) || name.starts_with('.') {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file() {
                let rel = path.strip_prefix(root).unwrap_or(&path);
                let rel_posix = rel.to_string_lossy().replace('\\', "/");
                let parent_hidden = rel
                    .iter()
                    .take(rel.iter().count().saturating_sub(1))
                    .any(|part| part.to_string_lossy().starts_with('.'));
                if parent_hidden {
                    continue;
                }
                found.push((rel_posix, path));
            }
        }
    }
    // rglob yields sorted order; replicate: sort by relative path.
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

/// Discover a package directory or a single module file.
pub fn discover(path: &Path) -> Result<Package> {
    if path.is_file() {
        return discover_file(path);
    }
    if !path.is_dir() {
        return Err(PymzError::new(format!(
            "Source path does not exist: {}",
            path.display()
        )));
    }
    discover_directory(path)
}

fn discover_directory(root: &Path) -> Result<Package> {
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let has_root_init = root.join("__init__.py").is_file();

    let mut modules: Vec<ModuleInfo> = Vec::new();
    let mut data_files: Vec<DataFileInfo> = Vec::new();
    for (relpath, path) in iter_source_files(root)? {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let stem = file_name.strip_suffix(".py").unwrap_or(&file_name).to_string();
        if path.extension().map(|ext| ext == "py").unwrap_or(false) {
            let is_init = file_name == "__init__.py";
            let relative = Path::new(&relpath);
            let mut parts: Vec<String> = vec![name.clone()];
            for component in relative.iter().take(relative.iter().count() - 1) {
                parts.push(component.to_string_lossy().to_string());
            }
            if !is_init {
                parts.push(stem);
            }
            let dotted = parts.join(".");
            let source = fs::read_to_string(&path).map_err(|error| {
                PymzError::new(format!("cannot read {}: {error}", path.display()))
            })?;
            let scan = scan::scan_source(&source);
            let name_valid = is_identifier(&name) && valid_components(&dotted);
            modules.push(ModuleInfo {
                path: path.clone(),
                relpath: format!("{name}/{relpath}"),
                module: dotted,
                is_package: is_init,
                name_valid,
                scan,
            });
        } else if !file_name.starts_with('.') {
            data_files.push(DataFileInfo {
                path,
                relpath,
            });
        }
    }

    modules.sort_by(|a, b| a.module.cmp(&b.module));
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for info in &modules {
        if let Some(clash) = seen.get(&info.module) {
            return Err(PymzError::new(format!(
                "Module name {:?} is defined by both {} and {}; rename one of them.",
                info.module, clash, info.relpath
            )));
        }
        seen.insert(info.module.clone(), info.relpath.clone());
    }

    if modules.is_empty() {
        return Err(PymzError::new(format!(
            "No Python modules found under {}.",
            root.display()
        )));
    }

    let root_valid = is_identifier(&name);
    Ok(Package {
        root: root.to_path_buf(),
        name: if root_valid { name } else { String::new() },
        modules,
        data_files,
        has_root_init,
    })
}

fn discover_file(path: &Path) -> Result<Package> {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let stem = file_name.strip_suffix(".py").unwrap_or(&file_name).to_string();
    let source =
        fs::read_to_string(path).map_err(|error| PymzError::new(format!("cannot read: {error}")))?;
    let module_scan = scan::scan_source(&source);
    let name_valid = is_identifier(&stem);
    let module = stem.clone();
    Ok(Package {
        root: path.to_path_buf(),
        name: if name_valid { stem } else { String::new() },
        modules: vec![ModuleInfo {
            path: path.to_path_buf(),
            relpath: file_name,
            module,
            is_package: false,
            name_valid,
            scan: module_scan,
        }],
        data_files: Vec::new(),
        has_root_init: false,
    })
}

// ------------------------------------------------------------ resolution

/// Resolved imports of one module (mirrors the Python `ModuleImports`).
#[derive(Debug, Clone, Default)]
pub struct ModuleImports {
    pub module: String,
    pub internal: Vec<String>,
    /// (name, "stdlib" | "third-party"), sorted.
    pub external: Vec<(String, String)>,
    pub errors: Vec<String>,
}

fn parent_package(module: &str) -> Vec<&str> {
    let parts: Vec<&str> = module.split('.').collect();
    if parts.len() > 1 {
        parts[..parts.len() - 1].to_vec()
    } else {
        Vec::new()
    }
}

fn is_ancestor_of(candidate: &str, module: &str) -> bool {
    let parts: Vec<&str> = module.split('.').collect();
    (1..parts.len()).any(|length| parts[..length].join(".") == candidate)
}

fn resolve_relative_base(
    module: &str,
    level: usize,
    is_package: bool,
    errors: &mut Vec<String>,
    line: usize,
) -> Option<Vec<String>> {
    let anchor: Vec<String> = if is_package {
        module.split('.').map(str::to_string).collect()
    } else {
        parent_package(module).iter().map(|part| part.to_string()).collect()
    };
    if level == 0 || level - 1 >= anchor.len() {
        errors.push(format!(
            "line {line}: relative import beyond the top-level package ({dots} in {module})",
            dots = ".".repeat(level)
        ));
        return None;
    }
    let keep = anchor.len().saturating_sub(level - 1);
    Some(anchor[..keep].to_vec())
}

/// Resolve one module's imports against the module inventory.
pub fn resolve_module_imports(
    module: &str,
    refs: &[ImportRef],
    known: &BTreeSet<String>,
    package_roots: &BTreeSet<String>,
    is_package: bool,
) -> ModuleImports {
    let mut internal: BTreeSet<String> = BTreeSet::new();
    let mut external: BTreeMap<String, String> = BTreeMap::new();
    let mut errors: Vec<String> = Vec::new();
    let mut top_roots: BTreeSet<String> = package_roots.clone();
    top_roots.insert(module.split('.').next().unwrap_or(module).to_string());

    fn add_target(
        target: &str,
        module: &str,
        line: usize,
        known: &BTreeSet<String>,
        top_roots: &BTreeSet<String>,
        internal: &mut BTreeSet<String>,
        external: &mut BTreeMap<String, String>,
        errors: &mut Vec<String>,
    ) {
        if target.is_empty() || target == module || is_ancestor_of(target, module) {
            return;
        }
        if known.contains(target) {
            internal.insert(target.to_string());
            return;
        }
        let top = target.split('.').next().unwrap_or(target);
        if top_roots.contains(top) {
            errors.push(format!(
                "line {line}: import of {target:?} does not match any module in the package"
            ));
            return;
        }
        let scope = if is_stdlib_module(top) {
            "stdlib"
        } else {
            "third-party"
        };
        external.insert(top.to_string(), scope.to_string());
    }

    for reference in refs {
        if reference.kind == "import" {
            let target = reference.module.clone().unwrap_or_default();
            add_target(
                &target,
                module,
                reference.line,
                known,
                &top_roots,
                &mut internal,
                &mut external,
                &mut errors,
            );
            continue;
        }
        // from-imports
        let base: String = if reference.level > 0 {
            let Some(base_parts) =
                resolve_relative_base(module, reference.level, is_package, &mut errors, reference.line)
            else {
                continue;
            };
            let mut parts = base_parts;
            if let Some(name) = &reference.module {
                parts.push(name.clone());
            }
            parts.join(".")
        } else {
            match &reference.module {
                Some(name) => name.clone(),
                None => {
                    errors.push(format!("line {}: import without a module", reference.line));
                    continue;
                }
            }
        };
        add_target(
            &base,
            module,
            reference.line,
            known,
            &top_roots,
            &mut internal,
            &mut external,
            &mut errors,
        );
        for name in &reference.names {
            if name == "*" {
                continue;
            }
            let candidate = if base.is_empty() {
                name.clone()
            } else {
                format!("{base}.{name}")
            };
            if known.contains(&candidate) && !is_ancestor_of(&candidate, module) && candidate != *module
            {
                internal.insert(candidate);
            }
        }
    }

    ModuleImports {
        module: module.to_string(),
        internal: internal.into_iter().collect(),
        external: external.into_iter().collect(),
        errors,
    }
}

/// Resolve imports for every module in a package.
pub fn resolve_package_imports(
    package: &Package,
) -> BTreeMap<String, ModuleImports> {
    let known = {
        let mut set = package.module_names();
        for prefix in package.namespace_packages() {
            set.insert(prefix);
        }
        set
    };
    let mut roots: BTreeSet<String> = package
        .modules
        .iter()
        .map(|info| info.module.split('.').next().unwrap_or_default().to_string())
        .collect();
    if !package.name.is_empty() {
        roots.insert(package.name.clone());
    }
    let mut resolved = BTreeMap::new();
    for info in &package.modules {
        let result = resolve_module_imports(
            &info.module,
            &info.scan.imports,
            &known,
            &roots,
            info.is_package,
        );
        resolved.insert(info.module.clone(), result);
    }
    resolved
}

// ------------------------------------------------------------- stdlib set

/// CPython 3.11 `sys.stdlib_module_names` (top-level entries), used for
/// stdlib vs third-party classification exactly like the Python
/// implementation.
const STDLIB_MODULES: &[&str] = &[
    "__future__", "_thread", "abc", "aifc", "antigravity", "argparse", "array", "ast",
    "asynchat", "asyncio", "asyncore", "atexit", "audioop", "base64", "bdb", "binascii",
    "binhex", "bisect", "builtins", "bz2", "cProfile", "calendar", "cgi", "cgitb", "chunk",
    "cmath", "cmd", "code", "codecs", "codeop", "collections", "colorsys", "compileall",
    "concurrent", "configparser", "contextlib", "contextvars", "copy", "copyreg", "crypt",
    "csv", "ctypes", "curses", "dataclasses", "datetime", "dbm", "decimal", "difflib",
    "dis", "distutils", "doctest", "email", "encodings", "ensurepip", "enum", "errno",
    "faulthandler", "fcntl", "filecmp", "fileinput", "fnmatch", "fractions", "ftplib",
    "functools", "gc", "getopt", "getpass", "gettext", "glob", "graphlib", "grp", "gzip",
    "hashlib", "heapq", "hmac", "html", "http", "imaplib", "imghdr", "imp", "importlib",
    "inspect", "io", "ipaddress", "itertools", "json", "keyword", "lib2to3", "linecache",
    "locale", "logging", "lzma", "mailbox", "mailcap", "marshal", "math", "mimetypes",
    "mmap", "modulefinder", "msilib", "msvcrt", "multiprocessing", "netrc", "nis",
    "nntplib", "numbers", "operator", "optparse", "os", "ossaudiodev", "pathlib", "pdb",
    "pickle", "pickletools", "pipes", "pkgutil", "platform", "plistlib", "poplib", "posix",
    "posixpath", "pprint", "profile", "pstats", "pty", "pwd", "py_compile", "pyclbr",
    "pydoc", "queue", "quopri", "random", "re", "readline", "reprlib", "resource",
    "rlcompleter", "runpy", "sched", "secrets", "select", "selectors", "shelve", "shlex",
    "shutil", "signal", "site", "smtpd", "smtplib", "sndhdr", "socket", "socketserver",
    "spwd", "sqlite3", "ssl", "stat", "statistics", "string", "stringprep", "struct",
    "subprocess", "sunau", "symtable", "sys", "sysconfig", "syslog", "tabnanny", "tarfile",
    "telnetlib", "tempfile", "termios", "textwrap", "threading", "time", "timeit",
    "tkinter", "token", "tokenize", "tomllib", "trace", "traceback", "tracemalloc", "tty",
    "turtle", "types", "typing", "tzdata", "unicodedata", "unittest", "urllib", "uu",
    "uuid", "venv", "warnings", "wave", "weakref", "webbrowser", "wsgiref", "xdrlib",
    "xml", "xmlrpc", "zipapp", "zipfile", "zipimport", "zlib", "zoneinfo",
];

pub fn is_stdlib_module(name: &str) -> bool {
    STDLIB_MODULES.contains(&name)
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_package(root: &Path, files: &[(&str, &str)]) {
        for (relative, content) in files {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut file = std::fs::File::create(&path).unwrap();
            file.write_all(content.as_bytes()).unwrap();
        }
    }

    #[test]
    fn discovery_directory() {
        // Identifier-safe name: a hyphenated directory yields an invalid
        // package name (name == "") exactly like the Python reference.
        let root = std::env::temp_dir().join("pymz_parser_discover");
        let _ = fs::remove_dir_all(&root);
        write_package(
            &root,
            &[
                ("__init__.py", ""),
                ("math/fast.py", "import os\nfrom . import helper\n"),
                ("utils/helper.py", "def label(x):\n    return x\n"),
                ("data.txt", "payload"),
                ("__pycache__/junk.py", "x = 1\n"),
                ("build/ignored.py", "x = 2\n"),
            ],
        );
        let package = discover(&root).unwrap();
        assert_eq!(package.name, "pymz_parser_discover");
        assert_eq!(package.modules.len(), 3);
        let names: Vec<&str> = package.modules.iter().map(|m| m.module.as_str()).collect();
        assert!(names.contains(&"pymz_parser_discover"));
        assert!(names.contains(&"pymz_parser_discover.math.fast"));
        // data.txt is a data file; excluded dirs are skipped.
        assert_eq!(package.data_files.len(), 1);
        assert_eq!(package.data_files[0].relpath, "data.txt");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn duplicate_module_names_fail() {
        // a.py and a/__init__.py both map to the dotted name "pkg.a".
        let root = std::env::temp_dir().join("pymz-parser-dup");
        let _ = fs::remove_dir_all(&root);
        write_package(
            &root,
            &[
                ("__init__.py", ""),
                ("a.py", "x = 1\n"),
                ("a/__init__.py", "x = 2\n"),
            ],
        );
        let error = discover(&root).unwrap_err();
        assert!(error.message.contains("is defined by both"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolution_internal_external_errors() {
        let root = std::env::temp_dir().join("pymz_parser_resolve");
        let _ = fs::remove_dir_all(&root);
        write_package(
            &root,
            &[
                ("__init__.py", "from .math import fast\n"),
                ("math/fast.py", "import os\nfrom . import helper\nfrom .missing import x\n"),
                ("math/helper.py", "def h():\n    pass\n"),
            ],
        );
        let package = discover(&root).unwrap();
        let resolved = resolve_package_imports(&package);
        let init = &resolved["pymz_parser_resolve"];
        // `from .math import fast` edges to the namespace prefix (math)
        // and the module (math.fast).
        assert_eq!(
            init.internal,
            vec![
                "pymz_parser_resolve.math".to_string(),
                "pymz_parser_resolve.math.fast".to_string(),
            ]
        );
        let fast = &resolved["pymz_parser_resolve.math.fast"];
        assert_eq!(fast.external, vec![("os".to_string(), "stdlib".to_string())]);
        // `from . import helper` in a plain module resolves to the parent
        // package's submodule only — the bare parent is an ancestor of
        // this module and is never an edge (matching the Python
        // reference: only math.helper appears).
        assert_eq!(
            fast.internal,
            vec!["pymz_parser_resolve.math.helper".to_string()]
        );
        assert!(!fast.errors.is_empty());
        assert!(fast.errors[0].contains("missing"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stdlib_classification() {
        assert!(is_stdlib_module("os"));
        assert!(is_stdlib_module("json"));
        assert!(!is_stdlib_module("numpy"));
        assert!(!is_stdlib_module("mypackage"));
    }

    #[test]
    fn namespace_prefixes() {
        let root = std::env::temp_dir().join("pymz-parser-ns");
        let _ = fs::remove_dir_all(&root);
        write_package(&root, &[("ns/sub/mod.py", "x = 1\n")]);
        let package = discover(&root).unwrap();
        let namespaces = package.namespace_packages();
        assert!(namespaces.contains("pymz-parser-ns.ns"));
        assert!(namespaces.contains("pymz-parser-ns"));
        let _ = fs::remove_dir_all(&root);
    }
}
