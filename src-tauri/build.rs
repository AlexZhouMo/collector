use std::path::Path;

// 随包字幕的指纹：docs/subtitles 下所有 .ass 的路径和内容，加上字幕校准代码（src/normalize）。
// 应用启动时拿它和字幕库里记的指纹比（data::migrate::release_seed_subtitles），不同才把随包字幕
// 重新校准进字幕库。所以校对过字幕、或改过校准规则后编译出来的版本，装上后会自动更新字幕。
const STAMP_INPUTS: [(&str, &str); 2] = [("../docs/subtitles", "ass"), ("src/normalize", "rs")];

/// FNV-1a 64：只用来判断「变没变」，不引入额外依赖。
struct Fnv(u64);

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

fn hash_dir(dir: &Path, rel: &str, ext: &str, h: &mut Fnv) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        let name = format!("{rel}/{}", e.file_name().to_string_lossy());
        if path.is_dir() {
            hash_dir(&path, &name, ext, h);
        } else if path.extension().and_then(|s| s.to_str()) == Some(ext) {
            let Ok(bytes) = std::fs::read(&path) else { continue };
            h.write(name.as_bytes());
            h.write(&(bytes.len() as u64).to_le_bytes());
            h.write(&bytes);
        }
    }
}

fn main() {
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    for (dir, ext) in STAMP_INPUTS {
        println!("cargo:rerun-if-changed={dir}");
        hash_dir(Path::new(dir), "", ext, &mut h);
    }
    println!("cargo:rustc-env=COLLECTOR_SUBTITLE_STAMP={:016x}", h.0);
    tauri_build::build()
}
