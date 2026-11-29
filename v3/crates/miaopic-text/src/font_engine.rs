//! 全局统一 `MiSans VF` 零拷贝字体加载器（`memmap2` + 系统符号兜底，杜绝缺字与宋体回退）。

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use memmap2::Mmap;
use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};
use parley::{FontContext, LayoutContext};

use crate::profile::FontPairingConfig;

/// 已加载字体上下文摘要（供诊断与 UI 展示）。
#[derive(Clone, Debug)]
pub struct LoadedFontInfo {
    pub mono_family: String,
    pub cjk_family: String,
    pub using_bundled_mono: bool,
    pub using_bundled_cjk: bool,
}

/// 可变字体排版引擎上下文（全局首选 `MiSansVF.ttf`，附带符号/生僻字零拷贝兜底链）。
pub struct DualVfEngine {
    pub font_cx: FontContext,
    pub layout_cx: LayoutContext<()>,
    pub primary_family: String,
    pub fallback_families: Vec<String>,
    pub using_bundled_vf: bool,
    pub pairing: FontPairingConfig,
}

impl DualVfEngine {
    /// 从字体目录零拷贝加载 `MiSansVF.ttf`（全文本统一使用），并挂载系统符号字体防止缺字。
    pub fn load_from_dir(fonts_dir: Option<&Path>) -> Result<Self, String> {
        let mut font_cx = FontContext {
            collection: Collection::new(CollectionOptions {
                shared: false,
                system_fonts: false,
            }),
            source_cache: SourceCache::default(),
        };

        let bundled_misans = fonts_dir.and_then(discover_misans_vf);

        let mut primary_family = String::new();
        let mut using_bundled_vf = false;
        if let Some(path) = bundled_misans.as_deref() {
            if let Ok(name) = register_mmap_font(&mut font_cx, path) {
                primary_family = name;
                using_bundled_vf = true;
            }
        }

        // 若目录尚未放入 MiSansVF.ttf，回退至系统清晰黑体
        if primary_family.is_empty() {
            for candidate in fallback_cjk_font_paths() {
                if candidate.is_file() {
                    if let Ok(name) = register_mmap_font(&mut font_cx, &candidate) {
                        primary_family = name;
                        break;
                    }
                }
            }
        }

        if primary_family.is_empty() {
            return Err("未找到任何可用字体文件（请检查 assets/fonts/MiSansVF.ttf）".to_string());
        }

        // 注册轻量系统符号/Emoji 字体作为末级兜底（仅在 MiSans VF 未收录特殊符号时命中，杜绝缺字）
        let mut fallback_families = Vec::new();
        for candidate in fallback_symbol_font_paths() {
            if candidate.is_file() {
                if let Ok(name) = register_mmap_font(&mut font_cx, &candidate) {
                    if name != primary_family && !fallback_families.contains(&name) {
                        fallback_families.push(name);
                    }
                }
            }
        }

        Ok(Self {
            font_cx,
            layout_cx: LayoutContext::new(),
            primary_family,
            fallback_families,
            using_bundled_vf,
            pairing: FontPairingConfig::default(),
        })
    }

    pub fn info(&self) -> LoadedFontInfo {
        LoadedFontInfo {
            mono_family: self.primary_family.clone(),
            cjk_family: self.primary_family.clone(),
            using_bundled_mono: self.using_bundled_vf,
            using_bundled_cjk: self.using_bundled_vf,
        }
    }
}

fn register_mmap_font(font_cx: &mut FontContext, path: &Path) -> Result<String, std::io::Error> {
    let file = File::open(path)?;
    // SAFETY: 字体文件随应用只读分发或位于系统字体目录，运行期不被截断或修改。
    let mmap = unsafe { Mmap::map(&file)? };
    let blob = Blob::new(Arc::new(mmap));
    let registered = font_cx.collection.register_fonts(blob, None);
    let name = registered
        .first()
        .and_then(|(id, _)| font_cx.collection.family_name(*id))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "无效字体文件"))?
        .to_string();
    Ok(name)
}

fn discover_misans_vf(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<PathBuf> = None;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "ttf" && ext != "otf" && ext != "ttc" {
            continue;
        }
        let stem = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        if stem.contains("misans") {
            let is_vf = stem.contains("vf") || stem.contains("var") || stem.contains("wght");
            if best.is_none() || is_vf {
                best = Some(path);
            }
        }
    }
    best
}

fn fallback_cjk_font_paths() -> Vec<PathBuf> {
    let mut list = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let win_fonts = PathBuf::from(r"C:\Windows\Fonts");
        list.push(win_fonts.join("msyh.ttc"));
        list.push(win_fonts.join("msyh.ttf"));
        list.push(win_fonts.join("segoeui.ttf"));
    }
    #[cfg(target_os = "macos")]
    {
        list.push(PathBuf::from("/System/Library/Fonts/PingFang.ttc"));
    }
    #[cfg(target_os = "linux")]
    {
        list.push(PathBuf::from(
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        ));
    }
    list
}

fn fallback_symbol_font_paths() -> Vec<PathBuf> {
    let mut list = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let win_fonts = PathBuf::from(r"C:\Windows\Fonts");
        // 仅作 MiSans VF 未收录的 UI 图标/数学符号/Emoji 轮廓兜底
        list.push(win_fonts.join("seguisym.ttf"));
        list.push(win_fonts.join("seguiemj.ttf"));
        list.push(win_fonts.join("segoeui.ttf"));
        list.push(win_fonts.join("msyh.ttc"));
    }
    #[cfg(target_os = "macos")]
    {
        list.push(PathBuf::from("/System/Library/Fonts/Apple Symbols.ttf"));
    }
    list
}
