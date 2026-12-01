use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn push_unique(list: &mut Vec<PathBuf>, p: PathBuf) {
    if !list.contains(&p) {
        list.push(p);
    }
}

fn find_windres(manifest_dir: &Path, target: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let target_env = format!(
        "CARGO_TARGET_{}_LINKER",
        target.to_ascii_uppercase().replace('-', "_")
    );
    for key in [target_env.as_str(), "CC", "RUSTC_LINKER"] {
        if let Ok(v) = env::var(key) {
            if let Some(dir) = Path::new(v.trim()).parent() {
                push_unique(&mut candidates, dir.join("windres.exe"));
                push_unique(&mut candidates, dir.join("windres"));
            }
        }
    }
    if let Ok(kit) = env::var("W64DEVKIT") {
        let k = Path::new(kit.trim());
        push_unique(&mut candidates, k.join("bin").join("windres.exe"));
        push_unique(&mut candidates, k.join("windres.exe"));
    }
    // Developer workspace `.cargo/config.toml` (gitignored) may specify a GNU linker outside PATH.
    let cfg_path = manifest_dir.join("../../.cargo/config.toml");
    if let Ok(cfg) = fs::read_to_string(&cfg_path) {
        for line in cfg.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("linker") {
                if let Some((_, rhs)) = trimmed.split_once('=') {
                    let val = rhs.trim().trim_matches('"').trim_matches('\'');
                    if let Some(dir) = Path::new(val).parent() {
                        push_unique(&mut candidates, dir.join("windres.exe"));
                    }
                }
            }
        }
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    for name in ["windres", "x86_64-w64-mingw32-windres", "i686-w64-mingw32-windres"] {
        if Command::new(name).arg("--version").output().is_ok() {
            return Some(PathBuf::from(name));
        }
    }
    None
}

fn find_msvc_rc(arch: &str) -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let arch_dir = match arch {
        "x86_64" => "x64",
        "x86" => "x86",
        "aarch64" => "arm64",
        _ => return None,
    };
    if let Ok(sdk_dir) = env::var("WindowsSdkDir") {
        let bin = Path::new(sdk_dir.trim()).join("bin");
        if let Ok(ver) = env::var("WindowsSDKVersion") {
            let cand = bin.join(ver.trim().trim_end_matches('\\')).join(arch_dir).join("rc.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    if let Ok(pf86) = env::var("ProgramFiles(x86)") {
        let kits_bin = Path::new(&pf86).join("Windows Kits").join("10").join("bin");
        if let Ok(rd) = fs::read_dir(&kits_bin) {
            let mut vers: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
            vers.sort();
            for v in vers.into_iter().rev() {
                let cand = v.join(arch_dir).join("rc.exe");
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let assets_dir = manifest_dir.join("../../assets");
    let rc_path = assets_dir.join("ouuutput.rc");
    let ico_path = assets_dir.join("ouuutput.ico");

    println!("cargo:rerun-if-changed={}", rc_path.display());
    println!("cargo:rerun-if-changed={}", ico_path.display());

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if !rc_path.exists() || !ico_path.exists() {
        return;
    }

    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target = env::var("TARGET").unwrap_or_default();
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    if target_env == "msvc" {
        if let Some(rc_exe) = find_msvc_rc(&arch) {
            let res_file = out_dir.join("ouuutput_res.res");
            let status = Command::new(&rc_exe)
                .args([
                    "/nologo",
                    "/I",
                    assets_dir.to_str().unwrap_or("."),
                    "/fo",
                    res_file.to_str().unwrap(),
                    rc_path.to_str().unwrap(),
                ])
                .status();
            if let Ok(st) = status {
                if st.success() && res_file.exists() {
                    println!("cargo:rustc-link-arg={}", res_file.display());
                    return;
                }
            }
        }
    }

    let windres_fmt = match arch.as_str() {
        "x86_64" => "pe-x86-64",
        "x86" => "pe-i386",
        _ => return,
    };
    let Some(windres) = find_windres(&manifest_dir, &target) else {
        println!("cargo:warning=windres/rc.exe not found; skipping Windows icon embedding");
        return;
    };

    let res_obj = out_dir.join("ouuutput_res.o");
    let status = Command::new(&windres)
        .args([
            "-F",
            windres_fmt,
            "-I",
            assets_dir.to_str().unwrap_or("."),
            "-i",
            rc_path.to_str().unwrap(),
            "-o",
            res_obj.to_str().unwrap(),
            "-O",
            "coff",
        ])
        .status()
        .expect("failed to execute windres");
    if !status.success() {
        panic!("windres failed with status {status}");
    }
    if res_obj.exists() {
        println!("cargo:rustc-link-arg={}", res_obj.display());
    }
}
