//! Toolchain invocation: Cython codegen and C++ compilation, with the
//! same command construction and fail-closed rules as the Python
//! `backend.py` (argv parity is asserted by the differential tests).

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use pymz_linker::get_target;
use pymz_linker::host_matches;
use pymz_util::PymzError;
use pymz_util::Result;

/// Run a subprocess; on failure report the exit code and command head
/// exactly like the Python implementation.
pub fn run_command(program: &str, args: &[String]) -> Result<()> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| PymzError::new(format!("cannot execute {program}: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail: String = stderr
            .lines()
            .take(3)
            .collect::<Vec<&str>>()
            .join(" | ");
        let detail = if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        };
        return Err(PymzError::new(format!(
            "Command failed with exit code {}: {}{}",
            output.status.code().unwrap_or(-1),
            program,
            detail
        )));
    }
    Ok(())
}

/// Translate one Python module to C++ with an explicit dotted module
/// name (the `PyInit_*` symbol derives from the final component).
pub fn cythonize_module(
    source: &Path,
    output: &Path,
    module_name: &str,
    cython: &str,
) -> Result<()> {
    if source.extension().map(|ext| ext != "py").unwrap_or(true) || !source.is_file() {
        return Err(PymzError::new(format!(
            "Not a Python source file: {}",
            source.display()
        )));
    }
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let args = vec![
        "-3".to_string(),
        "--module-name".to_string(),
        module_name.to_string(),
        "--cplus".to_string(),
        "-o".to_string(),
        output.display().to_string(),
        source.display().to_string(),
    ];
    run_command(cython, &args)?;
    Ok(())
}

/// Compile generated C++ into a shared library for the target, with the
/// exact argv layout of the Python implementation.
#[allow(clippy::too_many_arguments)]
pub fn compile_shared(
    generated: &Path,
    artifact: &Path,
    target_name: &str,
    optimization: &str,
    compiler: Option<&str>,
    target_triple: Option<&str>,
    sysroot: Option<&Path>,
    python_include: Option<&Path>,
    extra_flags: &[String],
    debug_info: bool,
) -> Result<()> {
    let target = get_target(target_name)
        .map_err(|message| PymzError::new(message))?;
    let native = host_matches(&target);
    if !native && compiler.is_none() {
        return Err(PymzError::new(
            "Cross compilation requires --cc and target --python-include.".to_string(),
        ));
    }
    if !native && python_include.is_none() {
        return Err(PymzError::new(
            "Cross compilation requires --cc and target --python-include.".to_string(),
        ));
    }
    if target_name == "android-arm64" && (compiler.is_none() || python_include.is_none() || sysroot.is_none()) {
        return Err(PymzError::new(
            "Android requires --cc, --python-include, and --sysroot.".to_string(),
        ));
    }

    let include_dir: PathBuf = python_include
        .map(Path::to_path_buf)
        .unwrap_or_else(|| {
            // Host include directory (native builds only).
            std::env::var("MZPY_PYTHON_INCLUDE")
                .ok()
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    // Ask the interpreter present on the host (matching the
                    // Python implementation's sysconfig fallback).
                    which_interpreter()
                        .and_then(|python| {
                            let output = Command::new(python)
                                .args(["-c", "import sysconfig;print(sysconfig.get_paths()['include'])"])
                                .output()
                                .ok();
                            output
                                .filter(|result| result.status.success())
                                .map(|result| String::from_utf8_lossy(&result.stdout).trim().to_string())
                                .filter(|text| !text.is_empty())
                                .map(PathBuf::from)
                        })
                        .unwrap_or_else(|| PathBuf::from("python/include"))
                })
        });

    if let Some(parent) = artifact.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let cc = match compiler {
        Some(name) => name.to_string(),
        None => match native {
            true => "c++".to_string(),
            false => {
                return Err(PymzError::new(
                    "No C++ compiler selected; pass --cc.".to_string(),
                ))
            }
        },
    };

    let mut command: Vec<String> = vec![
        cc.clone(),
        "-shared".to_string(),
        "-fPIC".to_string(),
        format!("-O{optimization}"),
    ];
    if debug_info {
        command.push("-g".to_string());
    } else {
        command.push("-DNDEBUG".to_string());
    }
    if let Some(triple) = target_triple {
        command.push(format!("--target={triple}"));
    }
    if let Some(root) = sysroot {
        command.push(format!("--sysroot={}", root.display()));
    }
    command.extend(extra_flags.iter().cloned());
    command.push(format!("-I{}", include_dir.display()));
    command.push(generated.display().to_string());
    command.push("-o".to_string());
    command.push(artifact.display().to_string());
    if let Ok(extra) = std::env::var("MZPY_CXXFLAGS") {
        for part in extra.split_whitespace() {
            if !part.is_empty() {
                command.push(part.to_string());
            }
        }
    }
    // Drop the program name for run_command.
    let program = command.remove(0);
    run_command(&program, &command)
}

fn which_interpreter() -> Option<String> {
    for name in ["python3", "python"] {
        let path = std::env::var("PATH").unwrap_or_default();
        for directory in path.split(':') {
            if directory.is_empty() {
                continue;
            }
            let candidate = PathBuf::from(directory).join(name);
            if candidate.is_file() {
                return Some(candidate.display().to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_bin(directory: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join(name);
        std::fs::write(&path, body).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        path
    }

    #[test]
    fn cython_command_is_recorded_and_run() {
        let root = std::env::temp_dir().join("pymz-backend-cython");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // The stub honors the -o argument so the output file appears.
        let cython = fake_bin(
            &root,
            "cython",
            "#!/bin/sh\nout=\" \"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"-o\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\n[ -n \"$out\" ] && : > \"$out\"\nexit 0\n",
        );
        let source = root.join("mod.py");
        std::fs::write(&source, "x = 1\n").unwrap();
        let out = root.join("gen").join("mod.cpp");
        cythonize_module(&source, &out, "pkg.mod", cython.to_str().unwrap()).unwrap();
        assert!(out.is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cython_rejects_non_python_source() {
        let root = std::env::temp_dir().join("pymz-backend-bad");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("mod.txt");
        std::fs::write(&source, "x = 1\n").unwrap();
        let error = cythonize_module(&source, &root.join("m.cpp"), "m", "cython").unwrap_err();
        assert!(error.message.contains("Not a Python source file"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn failing_command_reports_exit_code() {
        let error = run_command("sh", &["-c".to_string(), "exit 3".to_string()]).unwrap_err();
        assert!(error.message.contains("exit code 3"));
    }

    #[test]
    fn cross_compilation_requires_cc() {
        let root = std::env::temp_dir().join("pymz-backend-cross");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Cross without a compiler fails first (matching the Python
        // reference, which checks the generic cross rule before the
        // Android sysroot rule).
        let error = compile_shared(
            &root.join("g.cpp"),
            &root.join("g.so"),
            "android-arm64",
            "2",
            None,
            None,
            None,
            None,
            &[],
            false,
        )
        .unwrap_err();
        assert!(error.message.contains("Cross compilation requires"));
        // With a compiler and include directory, Android still demands
        // an explicit sysroot.
        let include = root.join("include");
        std::fs::create_dir_all(&include).unwrap();
        let error = compile_shared(
            &root.join("g.cpp"),
            &root.join("g.so"),
            "android-arm64",
            "2",
            Some("clang++"),
            None,
            None,
            Some(include.as_path()),
            &[],
            false,
        )
        .unwrap_err();
        assert!(error.message.contains("Android requires"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
