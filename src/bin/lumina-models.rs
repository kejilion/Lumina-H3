//! Console model manager. Keep setup and models.cmd independent of the UI server.
use regex::Regex;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "models/tests.rs"]
mod tests;
#[path = "models/windows.rs"]
mod windows;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const GIB: f64 = 1_073_741_824.0;
const GROUPS: [(&str, &str); 7] = [
    ("short", "短视频 DWD4（静音）"),
    ("long", "多模态与长镜头 Pika（静音）"),
    ("audio", "音频 VAE（为视频添加声音）"),
    ("image", "图片"),
    ("x2", "2× 超分"),
    ("x4", "4× 超分"),
    ("all", "全部"),
];

fn valid_group(group: &str) -> bool {
    GROUPS.iter().any(|(name, _)| *name == group)
}

#[derive(Deserialize)]
struct Model {
    path: String,
    size: u64,
    groups: Vec<String>,
    url: String,
    #[serde(skip)]
    sha256: String,
}

fn manifest(root: &Path) -> Result<Vec<Model>> {
    let sums = fs::read_to_string(root.join("models.sha256"))?;
    let mut hashes = HashMap::new();
    for line in sums.lines() {
        let (hash, name) = line.split_once("  ").ok_or("models.sha256 内容无效。")?;
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || hashes.insert(name, hash).is_some()
        {
            return Err("models.sha256 内容无效。".into());
        }
    }
    let mut models: Vec<Model> = serde_json::from_slice(&fs::read(root.join("models.json"))?)?;
    let path = Regex::new(r"^(diffusion_models|text_encoders|loras|vae)/([\w.-]+\.safetensors)$")?;
    let url = Regex::new(
        r"^https://huggingface\.co/[\w-]+/[\w.-]+/resolve/[a-f0-9]{40}/(?:\w+/)?([\w.-]+\.safetensors)$",
    )?;
    for model in &mut models {
        let valid = path
            .captures(&model.path)
            .zip(url.captures(&model.url))
            .is_some_and(|(p, u)| p[2] == u[1]);
        if !valid
            || model.size == 0
            || model.groups.is_empty()
            || !model.groups.iter().all(|g| g != "all" && valid_group(g))
        {
            return Err(format!("模型清单条目无效 {}", model.path).into());
        }
        model.sha256 = hashes
            .remove(model.path.as_str())
            .ok_or("模型清单和 SHA-256 文件不匹配。")?
            .to_owned();
    }
    if models.is_empty() || !hashes.is_empty() {
        return Err("模型清单和 SHA-256 文件不匹配。".into());
    }
    Ok(models)
}

fn selected<'a>(models: &'a [Model], groups: &[String]) -> Vec<&'a Model> {
    models
        .iter()
        .filter(|model| {
            groups.is_empty()
                || groups
                    .iter()
                    .any(|g| g == "all" || model.groups.contains(g))
        })
        .collect()
}

fn verified(file: &mut File, model: &Model) -> Result<bool> {
    if file.metadata()?.len() != model.size {
        return Ok(false);
    }
    file.rewind()?;
    let mut sha = Sha256::new();
    let mut buf = vec![0; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    Ok(format!("{:x}", sha.finalize()) == model.sha256)
}

fn inspect(root: &Path, models: &[&Model], verify: bool) -> Result<usize> {
    println!(
        "模型目录 {} · {}",
        root.display(),
        if verify {
            "完整 SHA-256 校验"
        } else {
            "仅检查文件大小"
        }
    );
    let mut good = 0;
    for model in models {
        let path = root.join(&model.path);
        let status = if !path.try_exists()? {
            "缺少"
        } else if path.is_file()
            && path.metadata()?.len() == model.size
            && (!verify || verified(&mut File::open(&path)?, model)?)
        {
            good += 1;
            "符合"
        } else {
            "不符"
        };
        println!("{status} {}", model.path);
    }
    println!("符合 {good}/{} 项", models.len());
    Ok(good)
}

struct Project {
    root: PathBuf,
    override_dir: Option<String>,
}

impl Project {
    fn current() -> Result<Self> {
        let exe = env::current_exe()?;
        let dir = exe.parent().ok_or("无法定位模型管理器。")?;
        let root = match env::var_os("LUMINA_ROOT").filter(|v| !v.is_empty()) {
            Some(path) => std::path::absolute(path)?,
            None if dir
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|s| s == "target")
                && !dir.join("models.json").is_file() =>
            {
                dir.parent().unwrap().parent().unwrap().to_owned()
            }
            None => dir.to_owned(),
        };
        Ok(Self {
            root,
            override_dir: env::var("LUMINA_MODELS").ok().filter(|s| !s.is_empty()),
        })
    }

    fn resolve(&self, input: &str) -> Result<PathBuf> {
        let path = Path::new(input);
        if let Ok(suffix) = path.strip_prefix("~") {
            let home = env::var_os("USERPROFILE").ok_or("无法定位用户目录。")?;
            return Ok(std::path::absolute(PathBuf::from(home).join(suffix))?);
        }
        Ok(std::path::absolute(self.root.join(path))?)
    }

    fn model_root(&self) -> Result<PathBuf> {
        if let Some(value) = &self.override_dir {
            return self.resolve(value);
        }
        let setting = self.root.join("data/models-path.txt");
        if setting.is_file() {
            let value = fs::read_to_string(setting)?;
            let value = value.trim_start_matches('\u{feff}').trim();
            if !value.is_empty() {
                return self.resolve(value);
            }
        }
        Ok(self.root.join("engine/tela/models"))
    }

    fn set_source(&self, source: Option<&str>) -> Result<()> {
        let setting = self.root.join("data/models-path.txt");
        if let Some(value) = source {
            let path = self.resolve(value.trim().trim_matches('"'))?;
            if !path.is_dir() || inspect(&path, &selected(&manifest(&self.root)?, &[]), false)? == 0
            {
                return Err(
                    "请选含 diffusion_models、vae 等子目录且至少有一个匹配文件的模型根目录。"
                        .into(),
                );
            }
            fs::create_dir_all(self.root.join("data"))?;
            let tmp = setting.with_extension(format!("{}.tmp", std::process::id()));
            let mut file = File::create_new(&tmp)?;
            let result = write!(file, "{}", path.display()).and_then(|_| file.sync_all());
            drop(file);
            if let Err(err) = result.and_then(|_| fs::rename(&tmp, &setting)) {
                let _ = fs::remove_file(&tmp);
                return Err(err.into());
            }
        } else if setting.try_exists()? {
            fs::remove_file(setting)?;
        }
        println!("已更新目录。请重启工坊。");
        if self.override_dir.is_some() {
            println!("注意，当前 LUMINA_MODELS 环境变量优先于保存的路径。");
        }
        Ok(())
    }

    fn download(
        &self,
        models: &[&Model],
        free: u64,
        mut fetch: impl FnMut(&Model, &mut File, u64) -> Result<()>,
    ) -> Result<()> {
        let base = self.root.join("engine/tela/models");
        if self.model_root()? != base {
            return Err(
                "外部目录只读。下载前请用 --local 切回内置目录并取消 LUMINA_MODELS 覆盖。".into(),
            );
        }
        let mut pending = Vec::new();
        let mut needed = 0u64;
        for model in models {
            let path = base.join(&model.path);
            let part = path.with_extension("part");
            check_destination(&self.root, &path)?;
            check_destination(&self.root, &part)?;
            if path.try_exists()? {
                if !verified(&mut File::open(&path)?, model)? {
                    return Err(format!(
                        "已存在的模型不匹配，请手动移走后重试。未覆盖 {}",
                        path.display()
                    )
                    .into());
                }
                println!("校验通过，跳过 {}", model.path);
                continue;
            }
            let offset = if part.try_exists()? {
                let file = File::open(&part)?;
                let size = file.metadata()?.len();
                if !windows::single_file(&file)? || size > model.size {
                    return Err(format!("临时文件异常，请检查 {}", part.display()).into());
                }
                size
            } else {
                0
            };
            needed = needed
                .checked_add(model.size - offset)
                .ok_or("模型总大小超出限制。")?;
            pending.push((model, path, part, offset));
        }
        println!(
            "待下载 {:.2} GiB，当前可用 {:.2} GiB。",
            needed as f64 / GIB,
            free as f64 / GIB
        );
        if free < needed {
            return Err("磁盘空间不足，请减少所选组或改用已有模型目录。".into());
        }
        for (model, path, part, offset) in pending {
            check_destination(&self.root, &part)?;
            fs::create_dir_all(path.parent().unwrap())?;
            println!("准备下载或续传 {}", model.path);
            let mut file = OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .share_mode(0)
                .custom_flags(0x00200000) // FILE_FLAG_OPEN_REPARSE_POINT
                .open(&part)?;
            if file.metadata()?.len() != offset || !windows::single_file(&file)? {
                return Err("临时文件已变化，请勿同时运行多个下载。".into());
            }
            if offset < model.size {
                fetch(model, &mut file, offset)?;
            }
            file.sync_all()?;
            if !verified(&mut file, model)? {
                return Err(format!(
                    "SHA-256 校验未通过，未启用该模型。请移走 {} 后重试。",
                    part.display()
                )
                .into());
            }
            drop(file);
            windows::publish(&part, &path)?;
            println!("校验通过 {}", model.path);
        }
        Ok(())
    }
}

fn check_destination(root: &Path, path: &Path) -> Result<()> {
    for entry in path.ancestors().take_while(|p| *p != root) {
        match fs::symlink_metadata(entry) {
            Ok(meta) if meta.file_attributes() & 0x400 != 0 => {
                return Err(format!("下载目标不能重定向到其他路径 {}", entry.display()).into());
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
    }
    Ok(())
}

// curl --include emits a header block for every redirect. Validate the final block
// before appending a single byte, even if the server ignored the Range request.
fn receive(mut response: impl BufRead, file: &mut File, mut offset: u64, size: u64) -> Result<()> {
    loop {
        let mut headers = (&mut response).take(128 * 1024);
        let mut line = Vec::new();
        headers.read_until(b'\n', &mut line)?;
        let status: u16 = String::from_utf8_lossy(&line)
            .split_whitespace()
            .nth(1)
            .filter(|_| line.starts_with(b"HTTP/"))
            .ok_or("下载服务器响应无效。")?
            .parse()?;
        let mut range = None;
        let mut length = None;
        loop {
            line.clear();
            headers.read_until(b'\n', &mut line)?;
            if line == b"\r\n" || line == b"\n" {
                break;
            }
            let text = String::from_utf8_lossy(&line);
            let (name, value) = text.split_once(':').ok_or("下载响应头无效。")?;
            if name.eq_ignore_ascii_case("content-range")
                && range.replace(value.trim().to_owned()).is_some()
            {
                return Err("重复的 Content-Range。".into());
            }
            if name.eq_ignore_ascii_case("content-length")
                && length.replace(value.trim().parse::<u64>()?).is_some()
            {
                return Err("重复的 Content-Length。".into());
            }
        }
        if matches!(status, 100..=199 | 301 | 302 | 303 | 307 | 308) {
            continue;
        }
        if offset != 0 || status == 206 {
            if status != 206 || range != Some(format!("bytes {offset}-{}/{size}", size - 1)) {
                return Err("服务器未返回请求的续传区间。保留临时文件，请稍后重试。".into());
            }
        } else if status != 200 || range.is_some() {
            return Err(format!("下载失败 HTTP {status}").into());
        }
        if length.is_some_and(|v| v != size - offset) {
            return Err("响应长度与模型清单不匹配。".into());
        }
        break;
    }
    let mut last = Instant::now();
    let mut buf = vec![0; 1024 * 1024];
    loop {
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if n as u64 > size - offset {
            return Err("响应超过模型大小。".into());
        }
        file.write_all(&buf[..n])?;
        offset += n as u64;
        if last.elapsed() >= Duration::from_secs(2) || offset == size {
            print!(
                "\r  {:6.2}%  {:.2}/{:.2} GiB",
                offset as f64 * 100. / size as f64,
                offset as f64 / GIB,
                size as f64 / GIB
            );
            io::stdout().flush()?;
            last = Instant::now();
        }
    }
    println!();
    if offset != size {
        return Err("下载不完整。再次执行相同命令可续传。".into());
    }
    Ok(())
}

fn transfer(model: &Model, file: &mut File, offset: u64) -> Result<()> {
    let system = env::var_os("SystemRoot").ok_or("找不到 Windows 系统目录。")?;
    let mut curl = Command::new(PathBuf::from(system).join("System32/curl.exe"));
    curl.args([
        "--disable",
        "--silent",
        "--show-error",
        "--location",
        "--max-redirs",
        "10",
        "--globoff",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--include",
        "--suppress-connect-headers",
        "--connect-timeout",
        "60",
        "--speed-time",
        "60",
        "--speed-limit",
        "1",
        "--header",
        "Accept-Encoding: identity",
    ]);
    if offset != 0 {
        curl.arg("--range").arg(format!("{offset}-"));
    }
    let mut child = curl
        .arg("--url")
        .arg(&model.url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let body = BufReader::with_capacity(1024 * 1024, child.stdout.take().unwrap());
    let result = receive(body, file, offset, model.size);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(format!("curl 下载失败（{status}），再次执行相同命令可续传。").into());
    }
    Ok(())
}

#[derive(Default)]
struct Args {
    action: String,
    source: String,
    groups: Vec<String>,
    accepted: bool,
}

const HELP: &str = "Lumina 模型管理器
  models.cmd                         交互菜单
  models.cmd --check [--groups 组名…]     只读检查名称和大小
  models.cmd --verify [--groups 组名…]    完整校验 SHA-256
  models.cmd --use DIR [--accept-licenses]      只读引用已有模型目录
  models.cmd --local                           切回内置模型目录
  models.cmd --download 组名… [--accept-licenses] 下载模型到内置目录
组名可用空格分隔：short long audio image x2 x4 all
--accept-licenses 表示确认已取得授权并同意相关条款。";

fn parse(args: impl Iterator<Item = String>) -> Result<Args> {
    let mut opts = Args::default();
    let mut args = args.peekable();
    while let Some(raw) = args.next() {
        let (key, value) = raw
            .split_once('=')
            .map_or((raw.as_str(), None), |(k, v)| (k, Some(v)));
        if key == "--accept-licenses" && value.is_none() {
            opts.accepted = true;
            continue;
        }
        if !matches!(key, "--use" | "--groups" | "--download") && value.is_some() {
            return Err(format!("参数无效 {raw}").into());
        }
        match key {
            "-h" | "--help" => {
                return Ok(Args {
                    action: "--help".into(),
                    ..Default::default()
                });
            }
            "--groups" => (),
            "--use" | "--check" | "--verify" | "--local" | "--download"
                if opts.action.is_empty() =>
            {
                opts.action = key.into();
            }
            _ => return Err(format!("参数无效或操作冲突 {raw}").into()),
        }
        if key == "--use" {
            opts.source = value
                .map(str::to_owned)
                .or_else(|| args.next_if(|s| !s.starts_with('-')))
                .filter(|s| !s.trim().is_empty())
                .ok_or("请指定已有模型目录。")?;
        }
        if matches!(key, "--groups" | "--download") {
            if !opts.groups.is_empty() {
                return Err("请勿重复指定模型组。".into());
            }
            if let Some(group) = value {
                opts.groups.push(group.to_owned());
            } else {
                while let Some(group) = args.next_if(|s| !s.starts_with('-')) {
                    opts.groups.push(group);
                }
            }
            if opts.groups.is_empty() || opts.groups.iter().any(|g| !valid_group(g)) {
                return Err("模型组名无效。".into());
            }
        }
    }
    if (!opts.groups.is_empty()
        && !matches!(opts.action.as_str(), "--check" | "--verify" | "--download"))
        || (opts.accepted && !matches!(opts.action.as_str(), "--use" | "--download"))
    {
        return Err("请搭配相符的操作参数。".into());
    }
    Ok(opts)
}

fn ask(input: &mut impl BufRead, prompt: &str) -> Result<String> {
    print!("{prompt} > ");
    io::stdout().flush()?;
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        return Err("已中止。再次执行相同下载命令可续传。".into());
    }
    Ok(line.trim().to_owned())
}

fn run(project: &Project, mut args: Args, input: &mut impl BufRead) -> Result<u8> {
    if args.action.is_empty() {
        println!("当前模型目录 {}", project.model_root()?.display());
        println!(
            "1  引用已有模型（只读）\n2  选择模型下载\n3  快速检查\n4  完整校验\n5  切回内置目录\n0  跳过"
        );
        args.action = match ask(input, "选择操作，回车跳过")?.as_str() {
            "" | "0" => return Ok(0),
            "1" => {
                args.source = ask(input, "输入模型根目录")?;
                if args.source.is_empty() {
                    return Ok(0);
                }
                "--use"
            }
            "2" => {
                let models = manifest(&project.root)?;
                for (name, label) in GROUPS {
                    let size: f64 = selected(&models, &[name.to_owned()])
                        .iter()
                        .map(|m| m.size as f64)
                        .sum();
                    println!("  {name:<6} {:6.2} GiB  {label}", size / GIB);
                }
                args.groups = ask(input, "输入组名，空格分隔，例如 short audio，回车取消")?
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
                if args.groups.is_empty() {
                    return Ok(0);
                }
                if args.groups.iter().any(|g| !valid_group(g)) {
                    return Err("模型组名无效。".into());
                }
                "--download"
            }
            "3" => "--check",
            "4" => "--verify",
            "5" => "--local",
            _ => return Err("操作无效。".into()),
        }
        .into();
    }
    if matches!(args.action.as_str(), "--use" | "--download") && !args.accepted {
        println!("请先阅读 README.md 和 NOTICE 中所选模型的许可、地域及用途限制。");
        if !ask(
            input,
            "若确认已取得适用授权并同意相关条款，请输入 YES，其他输入取消",
        )?
        .eq_ignore_ascii_case("yes")
        {
            println!("已取消。");
            return Ok(1);
        }
    }
    match args.action.as_str() {
        "--help" => println!("{HELP}"),
        "--local" => project.set_source(None)?,
        "--use" => project.set_source(Some(&args.source))?,
        action => {
            let models = manifest(&project.root)?;
            let files = selected(&models, &args.groups);
            if action == "--download" {
                project.download(&files, windows::free_space(&project.root)?, transfer)?;
            } else {
                let good = inspect(&project.model_root()?, &files, action == "--verify")?;
                return Ok(u8::from(good != files.len()));
            }
        }
    }
    Ok(0)
}

fn main() -> ExitCode {
    let args = match parse(env::args().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}\n{HELP}");
            return ExitCode::from(2);
        }
    };
    match Project::current().and_then(|p| run(&p, args, &mut io::stdin().lock())) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("模型管理失败，{e}");
            ExitCode::FAILURE
        }
    }
}
