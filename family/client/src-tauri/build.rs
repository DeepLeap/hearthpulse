// 编译期将云端主机、隐蔽上报路径与 HMAC 签名密钥混淆为无规律字节表，防止二进制静态扫描提取

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=YUKE_CLOUD_URL");
    println!("cargo:rerun-if-env-changed=YUKE_SYNC_PATH");
    println!("cargo:rerun-if-env-changed=YUKE_SIGN_SECRET");
    println!("cargo:rerun-if-changed=../ui");

    let cloud_url = env::var("YUKE_CLOUD_URL")
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/')
        .to_string();
    let sync_path = env::var("YUKE_SYNC_PATH")
        .unwrap_or_else(|_| "/api/sync".to_string())
        .trim()
        .to_string();
    let sign_secret = env::var("YUKE_SIGN_SECRET")
        .unwrap_or_default()
        .trim()
        .to_string();

    // 生成确定性与时间混合的 32 字节混淆掩码
    let seed_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0x9E37_79B9_7F4A_7C15u128);
    let mut state: u64 = (seed_ns as u64) ^ ((seed_ns >> 64) as u64).wrapping_mul(0x517cc1b727220a95) ^ 0xA5A5_5A5A_3C3C_C3C3;
    let mut mask = [0u8; 32];
    for m in &mut mask {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *m = (state >> 24) as u8;
    }

    let seal = |input: &str, salt: u8| -> Vec<u8> {
        input
            .as_bytes()
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                let m = mask[i % mask.len()];
                let k = (i as u8).wrapping_mul(73).wrapping_add(salt);
                b ^ m ^ k
            })
            .collect()
    };

    let url_enc = seal(&cloud_url, 19);
    let path_enc = seal(&sync_path, 47);
    let sec_enc = seal(&sign_secret, 83);

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let generated = format!(
        "const SEAL_MASK: [u8; 32] = {:?};\n\
         const SEALED_URL: &[u8] = &{:?};\n\
         const SEALED_PATH: &[u8] = &{:?};\n\
         const SEALED_SECRET: &[u8] = &{:?};\n",
        mask, url_enc, path_enc, sec_enc
    );
    fs::write(out_dir.join("sealed_cfg.rs"), generated).expect("write sealed_cfg.rs failed");

    tauri_build::build()
}
