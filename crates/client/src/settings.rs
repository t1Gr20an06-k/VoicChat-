use crate::{Args, PttKey};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
struct Settings {
    server: String,
    username: Option<String>,
    ca_cert: PathBuf,
    input_device: Option<String>,
    output_device: Option<String>,
    mute: bool,
    push_to_talk: bool,
    #[serde(default)]
    ptt_key: PttKey,
    #[serde(default)]
    noise_reduction: bool,
}
fn path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("VoicChat").join("client.json"))
}
pub fn load(args: &mut Args) {
    let Some(path) = path() else {
        return;
    };
    let Ok(data) = std::fs::read(path) else {
        return;
    };
    let Ok(s) = serde_json::from_slice::<Settings>(&data) else {
        return;
    };
    if let Ok(server) = s.server.parse() {
        args.server = server;
    }
    args.username = s.username;
    args.ca_cert = s.ca_cert;
    args.input_device = s.input_device;
    args.output_device = s.output_device;
    args.mute = s.mute;
    args.push_to_talk = s.push_to_talk;
    args.ptt_key = s.ptt_key;
    args.noise_reduction = s.noise_reduction;
}
pub fn save(args: &Args) -> Result<()> {
    let path = path().context("LOCALAPPDATA unavailable")?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(path, serialize(args)?)?;
    Ok(())
}
fn serialize(args: &Args) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec_pretty(&Settings {
        server: args.server.to_string(),
        username: args.username.clone(),
        ca_cert: args.ca_cert.clone(),
        input_device: args.input_device.clone(),
        output_device: args.output_device.clone(),
        mute: args.mute,
        push_to_talk: args.push_to_talk,
        ptt_key: args.ptt_key,
        noise_reduction: args.noise_reduction,
    })?)
}
#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[test]
    fn saved_settings_never_contain_password() {
        let args = Args::parse_from([
            "client",
            "--username",
            "alice",
            "--password",
            "secret-never-save",
            "--noise-reduction",
        ]);
        let bytes = serialize(&args).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("secret-never-save"));
        assert!(!text.contains("password"));
        assert!(
            serde_json::from_str::<Settings>(&text)
                .unwrap()
                .noise_reduction
        );
        assert_eq!(
            serde_json::from_str::<Settings>(&text)
                .unwrap()
                .username
                .as_deref(),
            Some("alice")
        );
        let mut old: serde_json::Value = serde_json::from_str(&text).unwrap();
        old.as_object_mut().unwrap().remove("noise_reduction");
        assert!(
            !serde_json::from_value::<Settings>(old)
                .unwrap()
                .noise_reduction
        );
    }
}
