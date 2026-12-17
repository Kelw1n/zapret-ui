use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

pub const DEFAULT_FOLDER: &str = r"D:\zapret-discord-youtube-1.10.2";

pub struct Profile {
    pub filename: String,
    pub label: String,
}

fn profile(filename: String) -> Option<Profile> {
    // Match the strategy names shipped in this release.
    if !filename.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'.' | b'(' | b')' | b'_' | b'-')
    }) {
        return None;
    }
    let lowercase = filename.to_ascii_lowercase();
    let stem = lowercase.strip_suffix(".bat")?;
    let label = if stem == "general" {
        "General".to_owned()
    } else {
        let suffix = stem.strip_prefix("general (")?.strip_suffix(')')?;
        if suffix.trim().is_empty() {
            return None;
        }
        filename[9..filename.len() - 5].to_owned()
    };
    Some(Profile { filename, label })
}

pub fn executable(folder: &Path) -> PathBuf {
    let v2 = folder.join("bin").join("winws2.exe");
    if v2.is_file() {
        v2
    } else {
        folder.join("bin").join("winws.exe")
    }
}

pub fn scan(folder: &Path) -> Result<Vec<Profile>, String> {
    let entries = fs::read_dir(folder).map_err(|err| format!("Папка недоступна ({err})."))?;
    if !executable(folder).is_file() || !folder.join("service.bat").is_file() {
        return Err("В папке должны быть service.bat и bin\\winws.exe или bin\\winws2.exe.".into());
    }
    let mut profiles = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("Не удалось прочитать папку ({err})."))?;
        if entry.path().is_file() {
            if let Some(profile) = entry.file_name().into_string().ok().and_then(profile) {
                profiles.push(profile);
            }
        }
    }
    profiles.sort_by_cached_key(|profile| {
        let label = profile.label.to_ascii_uppercase();
        if label == "GENERAL" {
            return (0, String::new(), 0, profile.filename.clone());
        }
        let stem = label.trim_end_matches(|c: char| c.is_ascii_digit());
        let number = label[stem.len()..].parse::<u32>().unwrap_or(0);
        (1, stem.to_owned(), number, profile.filename.clone())
    });
    if profiles.is_empty() {
        return Err("В папке нет стратегий general*.bat.".into());
    }
    Ok(profiles)
}

fn settings_file() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(|root| PathBuf::from(root).join("ZapretUI").join("settings.txt"))
}

pub fn load() -> (PathBuf, String) {
    if let Some(saved) = settings_file().and_then(|file| fs::read_to_string(file).ok()) {
        if let Some((folder, selection)) = saved.split_once('\n') {
            let folder = PathBuf::from(folder);
            if folder.is_absolute() {
                return (folder, selection.to_owned());
            }
        }
    }

    let default = PathBuf::from(DEFAULT_FOLDER);
    if !default.is_dir() {
        if let Ok(exe) = env::current_exe() {
            if let Some(folder) = exe.parent() {
                if folder.join("service.bat").is_file() {
                    return (folder.to_owned(), String::new());
                }
            }
        }
    }
    (default, String::new())
}

pub fn save(folder: &Path, selection: &str) -> io::Result<()> {
    let file = settings_file().ok_or_else(|| io::Error::other("LOCALAPPDATA недоступен"))?;
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(file, format!("{}\n{}", folder.display(), selection))
}

pub fn launch_args(folder: &Path, filename: &str) -> Result<String, String> {
    let input = fs::read_to_string(folder.join(filename))
        .map_err(|err| format!("Не удалось прочитать стратегию. {err}"))?;
    let command = if executable(folder)
        .file_name()
        .is_some_and(|name| name == "winws2.exe")
    {
        r#""%BIN%winws2.exe""#
    } else {
        r#""%BIN%winws.exe""#
    };
    let unsupported = || "В стратегии не найдена поддерживаемая команда winws.exe.".to_owned();
    let mut lines = input.lines();
    let mut first = None;
    for line in lines.by_ref() {
        if line.trim_start().to_ascii_lowercase().starts_with("start ") {
            first = line.split_once(command).map(|(_, args)| args);
            break;
        }
    }
    let mut line = first.ok_or_else(unsupported)?;
    let mut source = String::new();
    loop {
        let trimmed = line.trim();
        if let Some(continuation) = trimmed.strip_suffix('^') {
            source.push_str(continuation.trim_end());
            source.push(' ');
            line = lines
                .by_ref()
                .find(|line| !line.trim().is_empty())
                .ok_or_else(unsupported)?;
        } else {
            source.push_str(trimmed);
            break;
        }
    }
    let source = source.replace("^!", "!");
    if !source.starts_with("--") || source.contains(['^', '\0']) {
        return Err(unsupported());
    }

    let source = with_bundled_lists(&folder.join("lists"), source)?;

    let flag = folder.join("utils").join("game_filter.enabled");
    let (tcp, udp) = parse_game_filter(&flag)?;

    let lua = format!("{}\\", folder.join("lua").display());
    let ws_mode = fs::read_to_string(folder.join("utils/youtube_ws.enabled")).unwrap_or_default();
    let mode = ws_mode
        .lines()
        .find_map(|line| line.strip_prefix("mode="))
        .unwrap_or("ws-disorder");
    let actions = match mode {
        "disabled" => "",
        "ws-fake" => "--lua-desync=fake:blob=gz:tcp_seq=-10000:tcp_ack=-66000:ip_id=zero:repeats=5 --lua-desync=multidisorder:pos=1,midsld:ip_id=zero",
        "ws-disorder2" => "--lua-desync=multidisorder:pos=1,sld+2,midsld+2,endhost-3:ip_id=zero",
        _ => "--lua-desync=multidisorder:pos=1,midsld-1:ip_id=zero",
    };
    let mut ws_options = String::new();
    let mut ws_profile = String::new();
    if mode != "disabled" {
        ws_options = format!(
            r#"--wf-tcp-empty=1 --ipcache-hostname=1 --lua-init=@"{lua}wssize-compensate.lua" --lua-init=@"{lua}wssize-retry.lua""#
        );
        if mode == "ws-fake" {
            ws_options.push_str(" --blob=gz:0x00000000");
        }
        ws_profile = format!("--name=GooglevideoWS --filter-tcp=443 --hostlist-domains=googlevideo.com --payload=all --in-range=-s1 --lua-desync=wssize_first_retry --lua-desync=wssize_compensate --in-range=x --lua-desync=wssize:wsize=1:scale=1 --payload=tls_client_hello {actions} --new");
    }
    let bin = format!("{}\\", folder.join("bin").display());
    let lists = format!("{}\\", folder.join("lists").display());
    let mut pieces = source.split('%');
    let mut args = pieces.next().unwrap_or_default().to_owned();
    while let Some(variable) = pieces.next() {
        args.push_str(match variable {
            "BIN" => &bin,
            "LUA" => &lua,
            "YoutubeWSOptions" => &ws_options,
            "YoutubeWSProfile" => &ws_profile,
            "LISTS" => &lists,
            "GameFilterTCP" => &tcp,
            "GameFilterUDP" => &udp,
            _ => {
                return Err(format!(
                    "Неподдерживаемая переменная в стратегии: %{variable}%."
                ))
            }
        });
        args.push_str(pieces.next().ok_or_else(unsupported)?);
    }
    for (name, default) in [
        ("ipset-exclude-user.txt", "203.0.113.113/32\r\n"),
        (
            "list-general-user.txt",
            "# Never leave this file empty\r\ndomain.example.abc\r\n",
        ),
        ("list-exclude-user.txt", "domain.example.abc\r\n"),
    ] {
        use std::io::Write;
        let path = folder.join("lists").join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(mut file) => file
                .write_all(default.as_bytes())
                .map_err(|err| format!("Не удалось записать {name}. {err}"))?,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("Не удалось создать {name}. {err}")),
        }
    }
    Ok(args)
}

pub fn needs_tcp_timestamps(args: &str) -> bool {
    args.split_ascii_whitespace().any(|arg| {
        if let Some(methods) = arg.strip_prefix("--dpi-desync-fooling=") {
            methods.split(',').any(|method| method == "ts")
        } else if let Some(action) = arg.strip_prefix("--lua-desync=") {
            action
                .split(':')
                .skip(1)
                .any(|param| param.starts_with("tcp_ts=") || param == "tcp_ts_up")
        } else {
            false
        }
    })
}

fn parse_game_filter(flag: &Path) -> Result<(String, String), String> {
    let content = match fs::read_to_string(flag) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(("12".to_owned(), "12".to_owned()));
        }
        Err(err) => return Err(format!("Не удалось прочитать настройки Game Filter. {err}")),
    };
    let mut mode = None;
    let mut tcp = None;
    let mut udp = None;
    for line in content.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(value) = line.strip_prefix("mode=") {
            mode = Some(value.trim().to_ascii_lowercase());
        } else if let Some(value) = line.strip_prefix("tcp=") {
            let value = value.trim();
            if !value.is_empty() {
                tcp = Some(value.to_owned());
            }
        } else if let Some(value) = line.strip_prefix("udp=") {
            let value = value.trim();
            if !value.is_empty() {
                udp = Some(value.to_owned());
            }
        } else if mode.is_none() {
            mode = Some(line.to_ascii_lowercase());
        }
    }
    let default_tcp = tcp.unwrap_or_else(|| "1024-65535".to_owned());
    let default_udp = udp.unwrap_or_else(|| "1024-65535".to_owned());
    Ok(match mode.as_deref().unwrap_or("") {
        "disabled" => ("12".to_owned(), "12".to_owned()),
        "all" => (default_tcp, default_udp),
        "tcp" => (default_tcp, "12".to_owned()),
        _ => ("12".to_owned(), default_udp),
    })
}

fn with_bundled_lists(lists: &Path, mut command: String) -> Result<String, String> {
    // Keep Flowseal and user lists intact. Attach supplements to the same
    // strategy blocks as the corresponding upstream include lists.
    for (upstream, supplements) in [
        (
            r#"--hostlist="%LISTS%list-general.txt""#,
            &[
                (
                    r#"--hostlist="%LISTS%soundcloud-hosts.txt""#,
                    "soundcloud-hosts.txt",
                    include_bytes!("../assets/soundcloud/hosts.txt").as_slice(),
                ),
                (
                    r#"--hostlist="%LISTS%spotify-hosts.txt""#,
                    "spotify-hosts.txt",
                    include_bytes!("../assets/spotify/hosts.txt").as_slice(),
                ),
            ][..],
        ),
        (
            r#"--ipset="%LISTS%ipset-all.txt""#,
            &[
                (
                    r#"--ipset="%LISTS%soundcloud-ipset.txt""#,
                    "soundcloud-ipset.txt",
                    include_bytes!("../assets/soundcloud/ipset.txt").as_slice(),
                ),
                (
                    r#"--ipset="%LISTS%discord-ipset.txt""#,
                    "discord-ipset.txt",
                    include_bytes!("../assets/discord/ipset.txt").as_slice(),
                ),
            ][..],
        ),
    ] {
        if command.contains(upstream) {
            let mut replacement = upstream.to_owned();
            for &(flag, filename, content) in supplements {
                let path = lists.join(filename);
                if fs::read(&path).as_deref().ok() != Some(content) {
                    fs::write(&path, content).map_err(|err| {
                        format!("Не удалось записать встроенный список {filename}. {err}")
                    })?;
                }
                replacement.push(' ');
                replacement.push_str(flag);
            }
            command = command.replace(upstream, &replacement);
        }
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v2_continuations_keep_final_lua_arguments() {
        let root = std::env::temp_dir().join(format!("zapret-parser-{}", std::process::id()));
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("lists")).unwrap();
        fs::write(root.join("bin/winws2.exe"), []).unwrap();
        fs::write(
            root.join("general.bat"),
            concat!(
                "start \"zapret\" /min \"%BIN%winws2.exe\" --wf-tcp-out=443 %YoutubeWSOptions% ^\n",
                "\n",
                "--lua-init=@\"%LUA%zapret-lib.lua\" ^\n",
                "\n",
                "%YoutubeWSProfile% --filter-tcp=443 --hostlist=\"%LISTS%list-general.txt\" --ipset=\"%LISTS%ipset-all.txt\" --lua-desync=fake:blob=tls_sferum:tcp_ts=-600000:repeats=8\n"
            ),
        )
        .unwrap();
        let args = launch_args(&root, "general.bat").unwrap();
        assert!(args.contains("--wf-tcp-out=443"));
        assert!(args.contains("zapret-lib.lua"));
        assert!(args.contains("--name=GooglevideoWS"));
        assert!(args.contains("soundcloud-hosts.txt"));
        assert!(args.contains("spotify-hosts.txt"));
        assert!(args.contains("soundcloud-ipset.txt"));
        assert!(args.contains("discord-ipset.txt"));
        assert!(needs_tcp_timestamps(&args));
        assert!(!args.contains('%'));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn detects_tcp_timestamps_in_v1_and_v2() {
        assert!(needs_tcp_timestamps("--dpi-desync-fooling=ts"));
        assert!(needs_tcp_timestamps("--dpi-desync-fooling=badseq,ts"));
        assert!(needs_tcp_timestamps("--lua-desync=fake:blob=stun2:tcp_ts=-600000:repeats=8"));
        assert!(needs_tcp_timestamps("--lua-desync=fakedsplit:pos=1:tcp_ts_up"));
        assert!(!needs_tcp_timestamps("--dpi-desync-fooling=badseq"));
        assert!(!needs_tcp_timestamps("--lua-desync=multisplit:pos=1:seqovl=661"));
    }

    #[test]
    fn parses_v1_and_v2_game_filter() {
        let root = std::env::temp_dir().join(format!("zapret-gf-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let flag = root.join("game_filter.enabled");
        assert_eq!(parse_game_filter(&flag).unwrap(), ("12".into(), "12".into()));
        fs::write(&flag, "all\r\n").unwrap();
        assert_eq!(
            parse_game_filter(&flag).unwrap(),
            ("1024-65535".into(), "1024-65535".into())
        );
        fs::write(&flag, "mode=tcp\r\ntcp=2000-3000\r\nudp=4000-5000\r\n").unwrap();
        assert_eq!(
            parse_game_filter(&flag).unwrap(),
            ("2000-3000".into(), "12".into())
        );
        fs::write(&flag, "mode=disabled\r\ntcp=1024-65535\r\nudp=1024-65535\r\n").unwrap();
        assert_eq!(parse_game_filter(&flag).unwrap(), ("12".into(), "12".into()));
        fs::remove_dir_all(root).unwrap();
    }
}
