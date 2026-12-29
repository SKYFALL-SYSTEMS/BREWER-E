use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use tempfile::{Builder, TempDir};
use tokio::{io::AsyncWriteExt, sync::Mutex, task::spawn_blocking};
use zip::ZipArchive;

#[derive(Clone, Copy)]
pub(crate) struct Engine {
    pub name: &'static str,
    version: &'static str,
    executable: &'static str,
    archive: &'static str,
    sha256: &'static str,
    size: u64,
    pub check_args: &'static [&'static str],
    pub run_args: &'static [&'static str],
}

pub(crate) const SING_BOX: Engine = Engine {
    name: "sing-box",
    version: "1.14.12",
    executable: "sing-box.exe",
    archive: "https://github.com/SagerNet/sing-box/releases/download/v1.14.12/sing-box-1.14.12-windows-amd64.zip",
    sha256: "9ac21f14aa2b5e7c9f93109959403fcdbce16932af774e134c34f0ee0da89a47",
    size: 31_405_525,
    check_args: &["check", "-c", "stdin", "--disable-color"],
    run_args: &["run", "-c", "stdin", "--disable-color"],
};

pub(crate) const XRAY: Engine = Engine {
    name: "xray",
    version: "26.12.22",
    executable: "xray.exe",
    archive: "https://github.com/XTLS/Xray-core/releases/download/v26.12.22/Xray-windows-64.zip",
    sha256: "911102b2e68f91e38c44a54081657c25c586a1f4119a809b68e24c2e382a369d",
    size: 17_059_899,
    check_args: &["run", "-test", "-format", "json", "-c", "stdin:"],
    run_args: &["run", "-format", "json", "-c", "stdin:"],
};

pub(crate) struct Provisioner {
    root: PathBuf,
    install: Mutex<()>,
}

impl Provisioner {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            install: Mutex::new(()),
        }
    }

    fn directory(&self, engine: Engine) -> PathBuf {
        self.root.join(engine.name).join(engine.version)
    }

    pub fn installed(&self, engine: Engine) -> bool {
        self.directory(engine).join(engine.executable).is_file()
    }

    pub fn installed_path(&self, engine: Engine) -> Option<PathBuf> {
        let path = self.directory(engine).join(engine.executable);
        path.is_file().then_some(path)
    }

    pub async fn compile_rule_set(&self, source_json: &Path, output_srs: &Path) -> Result<bool> {
        let Some(executable) = self.installed_path(SING_BOX) else {
            return Ok(false);
        };
        let parent = output_srs
            .parent()
            .context("Некорректный путь для компиляции .srs")?;
        tokio::fs::create_dir_all(parent).await?;
        let temp = tempfile::Builder::new()
            .prefix(".srs-")
            .suffix(".srs")
            .tempfile_in(parent)?;
        let temp_path = temp.into_temp_path();
        let target = temp_path.to_path_buf();

        let mut command = tokio::process::Command::new(&executable);
        command
            .args(["rule-set", "compile", "--disable-color", "-o"])
            .arg(&target)
            .arg(source_json);
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);

        let output = tokio::time::timeout(Duration::from_secs(30), command.output())
            .await
            .context("Истекло время компиляции списка в .srs")??;
        ensure!(
            output.status.success(),
            "sing-box не смог скомпилировать список в .srs: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        temp_path
            .persist(output_srs)
            .map_err(|error| error.error)?;
        Ok(true)
    }

    pub async fn ensure(&self, engine: Engine) -> Result<PathBuf> {
        ensure!(
            cfg!(all(target_os = "windows", target_arch = "x86_64")),
            "Эта сборка ядер поддерживает Windows x64."
        );

        let _install = self.install.lock().await;
        let destination = self.directory(engine);
        let executable = destination.join(engine.executable);
        if executable.is_file() {
            return Ok(executable);
        }

        let parent = destination.parent().context("Некорректный путь к ядру")?;
        tokio::fs::create_dir_all(parent).await?;
        let temporary = Builder::new().prefix(".download-").tempdir_in(parent)?;
        let archive = temporary.path().join("engine.zip");
        download(engine, &archive)
            .await
            .with_context(|| format!("Не удалось загрузить {}", engine.name))?;

        spawn_blocking(move || unpack(engine, temporary, &destination))
            .await?
            .with_context(|| format!("Не удалось установить {}", engine.name))?;
        Ok(executable)
    }
}

async fn download(engine: Engine, archive: &Path) -> Result<()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(120))
        .build()?;
    let mut response = client
        .get(engine.archive)
        .header(reqwest::header::USER_AGENT, "BREWER-E")
        .send()
        .await?
        .error_for_status()?;
    if let Some(length) = response.content_length() {
        ensure!(
            length == engine.size,
            "Размер архива не совпадает с релизом."
        );
    }

    let mut file = tokio::fs::File::create(archive).await?;
    let mut hash = Sha256::new();
    let mut length = 0;
    while let Some(chunk) = response.chunk().await? {
        length += chunk.len() as u64;
        ensure!(length <= engine.size, "Загружен слишком большой архив.");
        hash.update(&chunk);
        file.write_all(&chunk).await?;
    }
    let actual = format!("{:x}", hash.finalize());
    ensure!(
        length == engine.size && actual == engine.sha256,
        "Контрольная сумма SHA-256 архива не совпадает с релизом."
    );
    file.flush().await?;
    Ok(())
}

fn unpack(engine: Engine, temporary: TempDir, destination: &Path) -> Result<()> {
    let archive = File::open(temporary.path().join("engine.zip"))?;
    let mut archive = ZipArchive::new(archive)?;
    let payload = temporary.path().join("payload");
    fs::create_dir(&payload)?;

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if !entry.is_file() || entry.is_symlink() {
            continue;
        }
        let path = entry
            .enclosed_name()
            .context("Недопустимый путь в архиве")?;
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let lower_name = name.to_ascii_lowercase();
        let auxiliary = lower_name.ends_with(".dll")
            || lower_name.starts_with("license")
            || lower_name.starts_with("copying")
            || lower_name.starts_with("notice")
            || matches!(lower_name.as_str(), "geoip.dat" | "geosite.dat");
        if lower_name == engine.executable || auxiliary {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(payload.join(name))?;
            io::copy(&mut entry, &mut file)?;
        }
    }
    ensure!(
        payload.join(engine.executable).is_file(),
        "В архиве отсутствует исполняемый файл."
    );

    let parent = destination.parent().context("Некорректный путь к ядру")?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(parent.join(".install.lock"))?;
    lock.lock()?;
    if destination.join(engine.executable).is_file() {
        return Ok(());
    }
    if destination.exists() {
        // Move an incomplete installation aside while retaining atomic publication.
        fs::rename(destination, temporary.path().join("incomplete"))?;
    }
    fs::rename(payload, destination)?;
    Ok(())
}
