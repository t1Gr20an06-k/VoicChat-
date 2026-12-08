use std::{fs, io, path::Path};

use anyhow::{ensure, Context, Result};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct RoomPassword {
    password_hash: String,
}

pub fn read_password(folder: &Path) -> Result<Option<String>> {
    let path = folder.join("room.toml");
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("Чтение {}", path.display())),
    };
    let config: RoomPassword = toml::from_str(&content).context("Неверный формат room.toml")?;
    let hash = super::PasswordHash::new(&config.password_hash)
        .map_err(|error| anyhow::anyhow!("Некорректный хэш пароля комнаты: {error}"))?;
    ensure!(
        hash.algorithm.as_str() == "argon2id",
        "Пароль комнаты должен использовать Argon2id"
    );
    Ok(Some(config.password_hash))
}

pub fn set_password(folder: &Path, password: &str) -> Result<()> {
    ensure!(
        (8..=256).contains(&password.len()) && !password.trim().is_empty(),
        "Введите пароль комнаты от 8 до 256 байт"
    );
    let password_hash = super::hash_password(password)?;
    fs::create_dir_all(folder)?;
    let config = toml::to_string(&RoomPassword { password_hash })?;
    let temporary = folder.join(format!("room-{}.tmp", std::process::id()));
    fs::write(&temporary, config)?;
    if let Err(error) = fs::rename(&temporary, folder.join("room.toml")) {
        let _ = fs::remove_file(temporary);
        return Err(error).context("Не удалось сохранить пароль комнаты");
    }
    Ok(())
}

pub fn disable(folder: &Path) -> Result<()> {
    match fs::remove_file(folder.join("room.toml")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("Не удалось отключить вход по паролю комнаты"),
    }
}

pub fn new_token() -> Result<[u8; 32]> {
    let mut token = [0; 32];
    OsRng
        .try_fill_bytes(&mut token)
        .map_err(|error| anyhow::anyhow!("Не удалось создать токен сеанса: {error}"))?;
    Ok(token)
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && name.chars().count() <= 32
        && !name.chars().any(|character| character.is_control())
}
