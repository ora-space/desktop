use ora_application::{ScriptConfig, ScriptRuntime, ScriptSource};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Environment variable pointing to the UTF-8 JSON file containing resolved node inputs.
pub const ORA_INPUTS_FILE_ENV: &str = "ORA_INPUTS_FILE";
/// Environment variable pointing to the UTF-8 JSON file where scripts write structured outputs.
pub const ORA_OUTPUT_FILE_ENV: &str = "ORA_OUTPUT_FILE";
/// Maximum byte length for scalar `ORA_INPUT_<NAME>` environment variables passed to shell scripts.
const MAX_SCALAR_ENV_BYTES: usize = 32 * 1024;

/// A resolved host interpreter command (program + leading arguments such as `py -3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedInterpreter {
    pub program: PathBuf,
    pub prefix_args: Vec<OsString>,
    pub display_name: String,
}

/// A concrete process invocation prepared by a [`ScriptLanguageAdapter`].
#[derive(Debug, Clone)]
pub struct PreparedInvocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub extra_env: BTreeMap<String, String>,
    pub output_file: PathBuf,
}

/// Failures raised while preparing or interpreting a script invocation.
#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("script interpreter for `{runtime}` was not found in PATH")]
    InterpreterNotFound { runtime: &'static str },
    #[error("script file not found inside workspace: {path}")]
    FileNotFound { path: String },
    #[error("script file escapes workspace boundary: {path}")]
    FileEscapesWorkspace { path: String },
    #[error("failed to prepare temporary script files: {0}")]
    TempIo(#[from] std::io::Error),
}

/// Language-specific protocol for resolving an interpreter, preparing inputs/wrappers, and
/// extracting structured JSON outputs.
pub trait ScriptLanguageAdapter: Send + Sync {
    /// Probes the host environment for an executable interpreter.
    fn resolve_interpreter(&self) -> Result<ResolvedInterpreter, AdapterError>;

    /// Materializes any temporary wrapper/input files under `temp_dir` and returns the invocation.
    fn prepare_invocation(
        &self,
        config: &ScriptConfig,
        inputs: &Map<String, Value>,
        workspace_root: &Path,
        temp_dir: &Path,
        workspace_snapshot: Option<&Path>,
        isolated: bool,
    ) -> Result<PreparedInvocation, AdapterError>;
}

/// Returns the built-in adapter for `runtime`.
pub fn adapter_for(runtime: ScriptRuntime) -> Box<dyn ScriptLanguageAdapter> {
    match runtime {
        ScriptRuntime::Python => Box::new(PythonAdapter),
        ScriptRuntime::JavaScript => Box::new(JavaScriptAdapter),
        ScriptRuntime::Bash => Box::new(BashAdapter),
        ScriptRuntime::PowerShell => Box::new(PowerShellAdapter),
    }
}

/// Probes whether the host has an available interpreter for `runtime`.
pub fn probe_interpreter(runtime: ScriptRuntime) -> Result<ResolvedInterpreter, AdapterError> {
    adapter_for(runtime).resolve_interpreter()
}

/// Resolves a workspace-relative script file and guarantees its canonical path stays inside
/// `workspace_root` (rejecting missing files and symlinks that point outside the workspace).
pub fn resolve_workspace_file(
    workspace_root: &Path,
    relative_path: &str,
) -> Result<PathBuf, AdapterError> {
    let canonical_root =
        std::fs::canonicalize(workspace_root).map_err(|_| AdapterError::FileNotFound {
            path: relative_path.to_string(),
        })?;
    let candidate = canonical_root.join(relative_path);
    let canonical_file =
        std::fs::canonicalize(&candidate).map_err(|_| AdapterError::FileNotFound {
            path: relative_path.to_string(),
        })?;
    if !canonical_file.starts_with(&canonical_root) || !canonical_file.is_file() {
        return Err(AdapterError::FileEscapesWorkspace {
            path: relative_path.to_string(),
        });
    }
    Ok(strip_windows_verbatim(canonical_file))
}

/// Strips the `\\?\` verbatim prefix that `std::fs::canonicalize` adds on Windows so external
/// runtimes such as Node.js and Bash receive a standard drive path.
pub(super) fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(stripped) = text.strip_prefix(r"\\?\")
            && !stripped.starts_with("UNC\\")
        {
            return PathBuf::from(stripped);
        }
    }
    path
}

/// Writes `inputs` as UTF-8 JSON into `temp_dir/inputs.json` (mode `0600` on Unix so resolved
/// secrets cannot be read by other local users) and returns `(inputs_file, output_file)`.
fn write_io_files(
    temp_dir: &Path,
    inputs: &Map<String, Value>,
) -> Result<(PathBuf, PathBuf), AdapterError> {
    let inputs_file = temp_dir.join("inputs.json");
    let output_file = temp_dir.join("output.json");
    let serialized = serde_json::to_vec(inputs)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    write_private_file(&inputs_file, &serialized)?;
    Ok((inputs_file, output_file))
}

/// Creates a file readable and writable only by the current user (`0600` on Unix).
pub(super) fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

/// Builds the base `ORA_*` environment variables shared by all runtimes.
fn base_script_env(inputs_file: &Path, output_file: &Path) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert(
        ORA_INPUTS_FILE_ENV.to_string(),
        inputs_file.to_string_lossy().into_owned(),
    );
    env.insert(
        ORA_OUTPUT_FILE_ENV.to_string(),
        output_file.to_string_lossy().into_owned(),
    );
    env
}

/// Appends scalar `ORA_INPUT_<UPPER_NAME>` variables for shell runtimes.
fn append_shell_input_envs(env: &mut BTreeMap<String, String>, inputs: &Map<String, Value>) {
    for (name, value) in inputs {
        let rendered = match value {
            Value::Null => continue,
            Value::String(text) => text.clone(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(num) => num.to_string(),
            Value::Array(_) | Value::Object(_) => value.to_string(),
        };
        if rendered.len() <= MAX_SCALAR_ENV_BYTES {
            env.insert(format!("ORA_INPUT_{}", name.to_ascii_uppercase()), rendered);
        }
    }
}

/// Searches `PATH` (and Windows `PATHEXT`) for the first executable matching `candidates`.
fn find_in_path(candidates: &[(&str, &[&str])]) -> Option<ResolvedInterpreter> {
    let path_var = std::env::var_os("PATH")?;
    let paths: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    #[cfg(windows)]
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .filter(|ext| !ext.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();

    for (name, prefix_args) in candidates {
        for dir in &paths {
            let direct = dir.join(name);
            if direct.is_file() {
                return Some(ResolvedInterpreter {
                    program: direct,
                    prefix_args: prefix_args.iter().map(OsString::from).collect(),
                    display_name: (*name).to_string(),
                });
            }
            #[cfg(windows)]
            {
                for ext in &exts {
                    let with_ext = dir.join(format!("{name}{ext}"));
                    if with_ext.is_file() {
                        return Some(ResolvedInterpreter {
                            program: with_ext,
                            prefix_args: prefix_args.iter().map(OsString::from).collect(),
                            display_name: (*name).to_string(),
                        });
                    }
                }
            }
        }
    }
    None
}

struct PythonAdapter;

impl ScriptLanguageAdapter for PythonAdapter {
    fn resolve_interpreter(&self) -> Result<ResolvedInterpreter, AdapterError> {
        #[cfg(windows)]
        let candidates: &[(&str, &[&str])] = &[("python3", &[]), ("python", &[]), ("py", &["-3"])];
        #[cfg(not(windows))]
        let candidates: &[(&str, &[&str])] = &[("python3", &[]), ("python", &[])];
        find_in_path(candidates).ok_or(AdapterError::InterpreterNotFound {
            runtime: ScriptRuntime::Python.as_str(),
        })
    }

    fn prepare_invocation(
        &self,
        config: &ScriptConfig,
        inputs: &Map<String, Value>,
        workspace_root: &Path,
        temp_dir: &Path,
        workspace_snapshot: Option<&Path>,
        isolated: bool,
    ) -> Result<PreparedInvocation, AdapterError> {
        let interpreter = self.resolve_interpreter()?;
        let (inputs_file, output_file) = write_io_files(temp_dir, inputs)?;
        let mut extra_env = base_script_env(&inputs_file, &output_file);

        let mut args = interpreter.prefix_args;
        if isolated {
            // `-I` implies `-E -s -P`, ignoring all `PYTHON*` env vars and user site-packages.
            // `-X utf8` replaces `PYTHONUTF8` / `PYTHONIOENCODING`, which `-E` drops.
            args.push(OsString::from("-I"));
            args.push(OsString::from("-X"));
            args.push(OsString::from("utf8"));
        } else {
            extra_env.insert("PYTHONUTF8".to_string(), "1".to_string());
            extra_env.insert("PYTHONIOENCODING".to_string(), "utf-8".to_string());
        }
        match &config.source {
            ScriptSource::Inline { code } => {
                let user_file = temp_dir.join("user_script.py");
                let wrapper_file = temp_dir.join("ora_runner.py");
                std::fs::write(&user_file, code.as_bytes())?;
                std::fs::write(&wrapper_file, PYTHON_RUNNER_WRAPPER.as_bytes())?;
                args.push(wrapper_file.into_os_string());
                args.push(user_file.into_os_string());
            }
            ScriptSource::WorkspaceFile {
                path,
                args: user_args,
            } => {
                let resolved = workspace_snapshot.map_or_else(
                    || resolve_workspace_file(workspace_root, path),
                    |snapshot| Ok(snapshot.to_path_buf()),
                )?;
                args.push(resolved.into_os_string());
                args.extend(user_args.iter().map(OsString::from));
            }
        }
        Ok(PreparedInvocation {
            program: interpreter.program,
            args,
            extra_env,
            output_file,
        })
    }
}

/// Preserves the original .js package mode without inheriting the temporary directory's package.
pub(super) fn javascript_package_manifest(original: &Path) -> std::io::Result<Vec<u8>> {
    let mut package_type = serde_json::json!({});
    for ancestor in original.ancestors().skip(1) {
        if ancestor
            .file_name()
            .is_some_and(|name| name == "node_modules")
        {
            break;
        }
        match ora_utils::fs::read_regular_file_bounded(&ancestor.join("package.json"), 1024 * 1024)
        {
            Ok(contents) => {
                let contents = std::str::from_utf8(&contents)
                    .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
                let manifest: Value =
                    serde_json::from_str(contents.trim_start_matches('\u{feff}'))?;
                if let Some(kind @ ("module" | "commonjs")) =
                    manifest.get("type").and_then(Value::as_str)
                {
                    package_type["type"] = Value::String(kind.to_owned());
                }
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(package_type.to_string().into_bytes())
}

struct JavaScriptAdapter;

impl ScriptLanguageAdapter for JavaScriptAdapter {
    fn resolve_interpreter(&self) -> Result<ResolvedInterpreter, AdapterError> {
        find_in_path(&[("node", &[])]).ok_or(AdapterError::InterpreterNotFound {
            runtime: ScriptRuntime::JavaScript.as_str(),
        })
    }

    fn prepare_invocation(
        &self,
        config: &ScriptConfig,
        inputs: &Map<String, Value>,
        workspace_root: &Path,
        temp_dir: &Path,
        workspace_snapshot: Option<&Path>,
        _isolated: bool,
    ) -> Result<PreparedInvocation, AdapterError> {
        let interpreter = self.resolve_interpreter()?;
        let (inputs_file, output_file) = write_io_files(temp_dir, inputs)?;
        let extra_env = base_script_env(&inputs_file, &output_file);

        let mut args = interpreter.prefix_args;
        match &config.source {
            ScriptSource::Inline { code } => {
                let user_file = temp_dir.join("user_script.cjs");
                let wrapper_file = temp_dir.join("ora_runner.cjs");
                let wrapped_user = format!(
                    "{code}\nif (typeof main === 'function') {{ module.exports = {{ main }}; }}\n"
                );
                std::fs::write(&user_file, wrapped_user.as_bytes())?;
                std::fs::write(&wrapper_file, NODE_RUNNER_WRAPPER.as_bytes())?;
                args.push(wrapper_file.into_os_string());
                args.push(user_file.into_os_string());
            }
            ScriptSource::WorkspaceFile {
                path,
                args: user_args,
            } => {
                let resolved = workspace_snapshot.map_or_else(
                    || resolve_workspace_file(workspace_root, path),
                    |snapshot| Ok(snapshot.to_path_buf()),
                )?;
                args.push(resolved.into_os_string());
                args.extend(user_args.iter().map(OsString::from));
            }
        }
        Ok(PreparedInvocation {
            program: interpreter.program,
            args,
            extra_env,
            output_file,
        })
    }
}

struct BashAdapter;

/// Finds a host-native Bash on Windows. The WSL launcher cannot consume host script paths or
/// participate in the Windows script process tree; Git for Windows often exposes only git.exe
/// on PATH through its cmd directory, so also inspect the matching installation's bin directory.
#[cfg(windows)]
pub(super) fn find_windows_bash(paths: &[PathBuf]) -> Option<ResolvedInterpreter> {
    let program = paths
        .iter()
        .filter(|directory| {
            !directory.file_name().is_some_and(|name| {
                ["System32", "SysWOW64", "WindowsApps"]
                    .iter()
                    .any(|reserved| name.to_string_lossy().eq_ignore_ascii_case(reserved))
            })
        })
        .map(|directory| directory.join("bash.exe"))
        .find(|candidate| candidate.is_file())
        .or_else(|| {
            paths.iter().find_map(|directory| {
                if !directory
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("cmd"))
                    || !directory.join("git.exe").is_file()
                {
                    return None;
                }
                let candidate = directory.parent()?.join("bin").join("bash.exe");
                candidate.is_file().then_some(candidate)
            })
        })?;
    Some(ResolvedInterpreter {
        program,
        prefix_args: Vec::new(),
        display_name: "bash".to_string(),
    })
}

impl ScriptLanguageAdapter for BashAdapter {
    fn resolve_interpreter(&self) -> Result<ResolvedInterpreter, AdapterError> {
        #[cfg(windows)]
        let interpreter = std::env::var_os("PATH")
            .and_then(|path| find_windows_bash(&std::env::split_paths(&path).collect::<Vec<_>>()));
        #[cfg(not(windows))]
        let interpreter = find_in_path(&[("bash", &[])]);
        interpreter.ok_or(AdapterError::InterpreterNotFound {
            runtime: ScriptRuntime::Bash.as_str(),
        })
    }

    fn prepare_invocation(
        &self,
        config: &ScriptConfig,
        inputs: &Map<String, Value>,
        workspace_root: &Path,
        temp_dir: &Path,
        workspace_snapshot: Option<&Path>,
        _isolated: bool,
    ) -> Result<PreparedInvocation, AdapterError> {
        let interpreter = self.resolve_interpreter()?;
        let (inputs_file, output_file) = write_io_files(temp_dir, inputs)?;
        let mut extra_env = base_script_env(&inputs_file, &output_file);
        append_shell_input_envs(&mut extra_env, inputs);

        let mut args = interpreter.prefix_args;
        match &config.source {
            ScriptSource::Inline { code } => {
                let script_file = temp_dir.join("user_script.sh");
                // Normalize CRLF to LF so Bash never trips on a Windows line ending.
                let normalized = code.replace("\r\n", "\n");
                std::fs::write(&script_file, normalized.as_bytes())?;
                args.push(script_file.into_os_string());
            }
            ScriptSource::WorkspaceFile {
                path,
                args: user_args,
            } => {
                let resolved = workspace_snapshot.map_or_else(
                    || resolve_workspace_file(workspace_root, path),
                    |snapshot| Ok(snapshot.to_path_buf()),
                )?;
                args.push(resolved.into_os_string());
                args.extend(user_args.iter().map(OsString::from));
            }
        }
        Ok(PreparedInvocation {
            program: interpreter.program,
            args,
            extra_env,
            output_file,
        })
    }
}

struct PowerShellAdapter;

impl ScriptLanguageAdapter for PowerShellAdapter {
    fn resolve_interpreter(&self) -> Result<ResolvedInterpreter, AdapterError> {
        find_in_path(&[("pwsh", &[]), ("powershell", &[])]).ok_or(
            AdapterError::InterpreterNotFound {
                runtime: ScriptRuntime::PowerShell.as_str(),
            },
        )
    }

    fn prepare_invocation(
        &self,
        config: &ScriptConfig,
        inputs: &Map<String, Value>,
        workspace_root: &Path,
        temp_dir: &Path,
        workspace_snapshot: Option<&Path>,
        _isolated: bool,
    ) -> Result<PreparedInvocation, AdapterError> {
        let interpreter = self.resolve_interpreter()?;
        let (inputs_file, output_file) = write_io_files(temp_dir, inputs)?;
        let mut extra_env = base_script_env(&inputs_file, &output_file);
        append_shell_input_envs(&mut extra_env, inputs);

        let mut args = interpreter.prefix_args;
        args.push(OsString::from("-NoProfile"));
        args.push(OsString::from("-NonInteractive"));
        args.push(OsString::from("-ExecutionPolicy"));
        args.push(OsString::from("Bypass"));
        match &config.source {
            ScriptSource::Inline { code } => {
                let script_file = temp_dir.join("user_script.ps1");
                let wrapped = format!(
                    "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
                     $OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
                     $ErrorActionPreference = 'Stop'\n\
                     {code}\n"
                );
                // Write UTF-8 with BOM so Windows PowerShell 5.1 reads non-ASCII script text as UTF-8.
                let mut bytes = vec![0xEF, 0xBB, 0xBF];
                bytes.extend_from_slice(wrapped.as_bytes());
                std::fs::write(&script_file, bytes)?;
                args.push(OsString::from("-File"));
                args.push(script_file.into_os_string());
            }
            ScriptSource::WorkspaceFile {
                path,
                args: user_args,
            } => {
                let resolved = workspace_snapshot.map_or_else(
                    || resolve_workspace_file(workspace_root, path),
                    |snapshot| Ok(snapshot.to_path_buf()),
                )?;
                args.push(OsString::from("-File"));
                args.push(resolved.into_os_string());
                args.extend(user_args.iter().map(OsString::from));
            }
        }
        Ok(PreparedInvocation {
            program: interpreter.program,
            args,
            extra_env,
            output_file,
        })
    }
}

const PYTHON_RUNNER_WRAPPER: &str = r#"import asyncio
import importlib.util
import inspect
import json
import os
import sys

def _run():
    script_path = sys.argv[1]
    inputs_path = os.environ["ORA_INPUTS_FILE"]
    output_path = os.environ["ORA_OUTPUT_FILE"]
    with open(inputs_path, "r", encoding="utf-8") as fh:
        inputs = json.load(fh)
    spec = importlib.util.spec_from_file_location("ora_user_script", script_path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"unable to load script module: {script_path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    fn = getattr(module, "main", None)
    if not callable(fn):
        raise RuntimeError("inline Python script must define a callable `main(inputs)` function")
    sig = inspect.signature(fn)
    params = [
        p for p in sig.parameters.values()
        if p.kind in (inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.POSITIONAL_OR_KEYWORD)
    ]
    if len(params) == 0:
        result = fn()
    elif len(params) == 1 and params[0].name in ("inputs", "params", "args", "data"):
        result = fn(inputs)
    else:
        # Support Dify-style `def main(a, b)` when parameter names match declared inputs.
        kwargs = {p.name: inputs.get(p.name) for p in params}
        if any(p.name in inputs for p in params):
            result = fn(**kwargs)
        elif len(params) == 1:
            result = fn(inputs)
        else:
            result = fn(**kwargs)
    if inspect.isawaitable(result):
        result = asyncio.run(result)
    if result is not None:
        if not isinstance(result, dict):
            raise TypeError(f"main() must return a dict (JSON object), got {type(result).__name__}")
        with open(output_path, "w", encoding="utf-8") as fh:
            json.dump(result, fh, ensure_ascii=False)

if __name__ == "__main__":
    _run()
"#;

const NODE_RUNNER_WRAPPER: &str = r#"const fs = require('fs');

(async () => {
  const scriptPath = process.argv[2];
  const inputsPath = process.env.ORA_INPUTS_FILE;
  const outputPath = process.env.ORA_OUTPUT_FILE;
  const inputs = JSON.parse(fs.readFileSync(inputsPath, 'utf8'));
  const loaded = require(scriptPath);
  const fn = typeof loaded === 'function' ? loaded : loaded && loaded.main;
  if (typeof fn !== 'function') {
    throw new Error('inline JavaScript script must define a `main(inputs)` function');
  }
  const result = await fn(inputs);
  if (result !== undefined && result !== null) {
    if (typeof result !== 'object' || Array.isArray(result)) {
      throw new TypeError('main() must return a plain JSON object');
    }
    fs.writeFileSync(outputPath, JSON.stringify(result), 'utf8');
  }
})().catch((err) => {
  console.error(err && err.stack ? err.stack : String(err));
  process.exit(1);
});
"#;
