//! macOS 进程内 HEIC/HEIF → JPEG 转换。
//!
//! 使用 ImageIO 创建带方向变换的缩略图，并以白色背景属性编码 JPEG。
//! 不启动任何外部转码进程，因此 App Sandbox 可用。
//! 转换函数是同步 CPU/IO 工作，Tauri command 必须放进 `spawn_blocking`。

#![cfg(target_os = "macos")]

use std::ffi::c_void;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2_foundation::{NSString, NSURL};
use sha2::{Digest, Sha256};

const MAX_JPEG_EDGE: usize = 2048;
const K_CF_NUMBER_INT_TYPE: i64 = 9;

#[repr(C)]
struct OpaqueImageSource;
#[repr(C)]
struct OpaqueImageDestination;
#[repr(C)]
struct OpaqueImage;
#[repr(C)]
struct OpaqueColor;
#[repr(C)]
struct OpaqueDictionary;
#[repr(C)]
struct OpaqueNumber;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFURLRef = *const c_void;
type CFDictionaryRef = *mut OpaqueDictionary;
type CFNumberRef = *mut OpaqueNumber;

#[allow(improper_ctypes)]
#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CGImageSourceCreateWithURL(
        url: CFURLRef,
        options: CFDictionaryRef,
    ) -> *mut OpaqueImageSource;
    fn CGImageSourceCreateThumbnailAtIndex(
        source: *const OpaqueImageSource,
        index: usize,
        options: CFDictionaryRef,
    ) -> *mut OpaqueImage;
    fn CGImageDestinationCreateWithURL(
        url: CFURLRef,
        type_identifier: CFStringRef,
        count: usize,
        options: CFDictionaryRef,
    ) -> *mut OpaqueImageDestination;
    fn CGImageDestinationAddImage(
        destination: *const OpaqueImageDestination,
        image: *const OpaqueImage,
        properties: CFDictionaryRef,
    );
    fn CGImageDestinationFinalize(destination: *const OpaqueImageDestination) -> bool;
    static kCGImageSourceCreateThumbnailWithTransform: *const c_void;
    static kCGImageSourceThumbnailMaxPixelSize: *const c_void;
    static kCGImageDestinationBackgroundColor: *const c_void;
}

#[allow(improper_ctypes)]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGImageGetWidth(image: *const OpaqueImage) -> usize;
    fn CGImageGetHeight(image: *const OpaqueImage) -> usize;
    fn CGColorCreateSRGB(r: f64, g: f64, b: f64, a: f64) -> *mut OpaqueColor;
}

#[allow(improper_ctypes)]
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: CFTypeRef);
    fn CFDictionaryCreateMutable(
        allocator: *const c_void,
        capacity: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    fn CFDictionarySetValue(dict: CFDictionaryRef, key: *const c_void, value: *const c_void);
    fn CFNumberCreate(
        allocator: *const c_void,
        number_type: i64,
        value_ptr: *const c_void,
    ) -> CFNumberRef;
    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: [u8; 0];
    static kCFTypeDictionaryValueCallBacks: [u8; 0];
}

/// CoreFoundation/ImageIO/CoreGraphics 对象统一 RAII 释放；null 不调用 release。
struct Cf<T>(*mut T);

impl<T> Cf<T> {
    fn new(value: *mut T) -> Option<Self> {
        (!value.is_null()).then_some(Self(value))
    }

    fn as_ptr(&self) -> *mut T {
        self.0
    }
}

impl<T> Drop for Cf<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0.cast()) };
        }
    }
}

#[derive(Debug)]
pub enum HeicError {
    NotHeic(PathBuf),
    Io(String),
    Decode(String),
    Encode(String),
}

impl fmt::Display for HeicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotHeic(path) => write!(f, "不是 HEIC/HEIF 文件：{}", path.display()),
            Self::Io(message) => write!(f, "HEIC 文件访问失败：{message}"),
            Self::Decode(message) => write!(f, "HEIC 解码失败：{message}"),
            Self::Encode(message) => write!(f, "JPEG 编码失败：{message}"),
        }
    }
}

impl std::error::Error for HeicError {}

pub fn is_heic_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "heic" | "heif"))
        .unwrap_or(false)
}

/// EXIF 方向 1..8 下，显示宽高是否应交换。ImageIO 的实际像素变换由
/// `kCGImageSourceCreateThumbnailWithTransform=true` 负责，这里作纯判定与回归量具。
#[cfg(test)]
pub fn oriented_dimensions(width: usize, height: usize, orientation: u8) -> (usize, usize) {
    if matches!(orientation, 5..=8) {
        (height, width)
    } else {
        (width, height)
    }
}

/// 严格转换：成功返回应用缓存中的 JPEG 路径；失败返回具名错误，不修改原文件。
pub fn convert_heic_to_jpeg(source: &Path, cache_dir: &Path) -> Result<PathBuf, HeicError> {
    let metadata = validate_heic_source(source)?;
    std::fs::create_dir_all(cache_dir).map_err(|e| HeicError::Io(e.to_string()))?;
    prune_old_cache_entries(cache_dir);

    let identity = std::fs::canonicalize(source)
        .unwrap_or_else(|_| source.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|time| time.as_nanos())
        .unwrap_or_default();
    let digest = Sha256::digest(format!("{identity}:{}:{modified}", metadata.len()));
    let output = cache_dir.join(format!("{digest:x}.jpg"));
    if cached_jpeg_is_valid(&output) {
        return Ok(output);
    }
    let temporary = cache_dir.join(format!(".{}.part", uuid::Uuid::new_v4()));
    match encode_jpeg(source, &temporary) {
        Ok(()) => {
            std::fs::rename(&temporary, &output).map_err(|e| HeicError::Io(e.to_string()))?;
            Ok(output)
        }
        Err(error) => {
            if temporary.exists() {
                let _ = std::fs::remove_file(&temporary);
            }
            Err(error)
        }
    }
}

fn cached_jpeg_is_valid(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if metadata.len() < 16 {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 2];
    let mut trailer = [0u8; 2];
    use std::io::Seek;
    if file.read_exact(&mut header).is_err() || header != [0xff, 0xd8] {
        return false;
    }
    file.seek(std::io::SeekFrom::End(-2)).is_ok()
        && file.read_exact(&mut trailer).is_ok()
        && trailer == [0xff, 0xd9]
}

fn validate_heic_source(source: &Path) -> Result<std::fs::Metadata, HeicError> {
    if !is_heic_path(source) {
        return Err(HeicError::NotHeic(source.to_path_buf()));
    }
    let metadata = std::fs::metadata(source).map_err(|e| HeicError::Io(e.to_string()))?;
    if !metadata.is_file() {
        return Err(HeicError::Io("源路径不是普通文件".to_string()));
    }
    let mut header = [0u8; 64];
    let read = std::fs::File::open(source)
        .map_err(|e| HeicError::Io(e.to_string()))?
        .read(&mut header)
        .map_err(|e| HeicError::Io(e.to_string()))?;
    if !has_heic_signature(&header[..read]) {
        return Err(HeicError::NotHeic(source.to_path_buf()));
    }
    Ok(metadata)
}

fn has_heic_signature(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    bytes[8..].chunks_exact(4).any(|brand| {
        matches!(
            brand,
            b"heic"
                | b"heix"
                | b"hevc"
                | b"hevx"
                | b"heim"
                | b"heis"
                | b"hevm"
                | b"hevs"
                | b"mif1"
                | b"msf1"
                | b"heif"
        )
    })
}

fn prune_old_cache_entries(cache_dir: &Path) {
    let cutoff = SystemTime::now() - std::time::Duration::from_secs(24 * 60 * 60);
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .is_some_and(|modified| modified < cutoff);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn encode_jpeg(source: &Path, output: &Path) -> Result<(), HeicError> {
    let source_url = NSURL::fileURLWithPath(&NSString::from_str(&source.to_string_lossy()));
    let output_url = NSURL::fileURLWithPath(&NSString::from_str(&output.to_string_lossy()));
    let jpeg_type = NSString::from_str("public.jpeg");

    unsafe {
        let image_source = Cf::new(CGImageSourceCreateWithURL(
            Retained::<NSURL>::as_ptr(&source_url).cast(),
            std::ptr::null_mut(),
        ))
        .ok_or_else(|| HeicError::Decode("无法创建 ImageIO 数据源".to_string()))?;

        let thumbnail_options = make_thumbnail_options()?;
        let thumbnail = Cf::new(CGImageSourceCreateThumbnailAtIndex(
            image_source.as_ptr(),
            0,
            thumbnail_options.as_ptr(),
        ))
        .ok_or_else(|| HeicError::Decode("文件损坏或 ImageIO 不支持该 HEIC".to_string()))?;
        let width = CGImageGetWidth(thumbnail.as_ptr());
        let height = CGImageGetHeight(thumbnail.as_ptr());
        if width == 0 || height == 0 {
            return Err(HeicError::Decode("解码尺寸为零".to_string()));
        }

        let white = Cf::new(CGColorCreateSRGB(1.0, 1.0, 1.0, 1.0))
            .ok_or_else(|| HeicError::Encode("无法创建 JPEG 白色背景".into()))?;
        let properties = make_destination_properties(white.as_ptr())?;
        let destination = Cf::new(CGImageDestinationCreateWithURL(
            Retained::<NSURL>::as_ptr(&output_url).cast(),
            Retained::<NSString>::as_ptr(&jpeg_type).cast(),
            1,
            std::ptr::null_mut(),
        ))
        .ok_or_else(|| HeicError::Encode("无法创建 JPEG 输出".to_string()))?;
        CGImageDestinationAddImage(
            destination.as_ptr(),
            thumbnail.as_ptr(),
            properties.as_ptr(),
        );
        if !CGImageDestinationFinalize(destination.as_ptr()) {
            return Err(HeicError::Encode("ImageIO 未完成 JPEG 写入".to_string()));
        }
    }
    Ok(())
}

fn make_thumbnail_options() -> Result<Cf<OpaqueDictionary>, HeicError> {
    unsafe {
        let dict = Cf::new(CFDictionaryCreateMutable(
            std::ptr::null(),
            2,
            &kCFTypeDictionaryKeyCallBacks as *const _ as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const _ as *const c_void,
        ))
        .ok_or_else(|| HeicError::Decode("无法创建 ImageIO 选项".to_string()))?;
        CFDictionarySetValue(
            dict.as_ptr(),
            kCGImageSourceCreateThumbnailWithTransform,
            kCFBooleanTrue,
        );
        let max_edge = MAX_JPEG_EDGE as isize;
        let number = Cf::new(CFNumberCreate(
            std::ptr::null(),
            K_CF_NUMBER_INT_TYPE,
            &max_edge as *const isize as *const c_void,
        ))
        .ok_or_else(|| HeicError::Decode("无法创建尺寸上限".to_string()))?;
        CFDictionarySetValue(
            dict.as_ptr(),
            kCGImageSourceThumbnailMaxPixelSize,
            number.as_ptr().cast(),
        );
        Ok(dict)
    }
}

fn make_destination_properties(
    background: *mut OpaqueColor,
) -> Result<Cf<OpaqueDictionary>, HeicError> {
    unsafe {
        let dict = Cf::new(CFDictionaryCreateMutable(
            std::ptr::null(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const _ as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const _ as *const c_void,
        ))
        .ok_or_else(|| HeicError::Encode("无法创建 JPEG 输出属性".into()))?;
        CFDictionarySetValue(
            dict.as_ptr(),
            kCGImageDestinationBackgroundColor,
            background.cast(),
        );
        Ok(dict)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_truth_table_covers_all_eight_exif_values() {
        for orientation in 1..=8 {
            let expected = if orientation >= 5 {
                (600, 1200)
            } else {
                (1200, 600)
            };
            assert_eq!(oriented_dimensions(1200, 600, orientation), expected);
        }
        assert_eq!(oriented_dimensions(0, 0, 6), (0, 0));
    }

    fn png_fixture(width: u32, height: u32) -> Vec<u8> {
        let mut pixels: Vec<u8> = Vec::with_capacity((width * height * 4) as usize);
        for _y in 0..height {
            for x in 0..width {
                let alpha = if x < width / 2 { 0 } else { 255 };
                pixels.extend_from_slice(&[255, 0, 0, alpha]);
            }
        }
        let mut out = std::io::Cursor::new(Vec::new());
        image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(width, height, pixels)
            .expect("fixture dimensions")
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("PNG fixture");
        out.into_inner()
    }

    fn jpeg_dimensions(bytes: &[u8]) -> (usize, usize) {
        assert_eq!(&bytes[..2], &[0xff, 0xd8]);
        let mut i = 2usize;
        while i + 4 <= bytes.len() {
            if bytes[i] != 0xff {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            i += 2;
            if marker == 0xd8 || marker == 0xd9 {
                continue;
            }
            let len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
                let height = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as usize;
                let width = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as usize;
                return (width, height);
            }
            i += len;
        }
        panic!("JPEG SOF not found")
    }

    fn heic_fixture(path: &Path, width: u32, height: u32) {
        let png = path.with_extension("png");
        std::fs::write(&png, png_fixture(width, height)).unwrap();
        let source_url = NSURL::fileURLWithPath(&NSString::from_str(&png.to_string_lossy()));
        let output_url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let heic_type = NSString::from_str("public.heic");
        unsafe {
            let source = Cf::new(CGImageSourceCreateWithURL(
                Retained::<NSURL>::as_ptr(&source_url).cast(),
                std::ptr::null_mut(),
            ))
            .unwrap();
            let options = make_thumbnail_options().unwrap();
            let image = Cf::new(CGImageSourceCreateThumbnailAtIndex(
                source.as_ptr(),
                0,
                options.as_ptr(),
            ))
            .unwrap();
            let destination = Cf::new(CGImageDestinationCreateWithURL(
                Retained::<NSURL>::as_ptr(&output_url).cast(),
                Retained::<NSString>::as_ptr(&heic_type).cast(),
                1,
                std::ptr::null_mut(),
            ))
            .expect("ImageIO HEIC encoder");
            CGImageDestinationAddImage(destination.as_ptr(), image.as_ptr(), std::ptr::null_mut());
            assert!(CGImageDestinationFinalize(destination.as_ptr()));
        }
    }

    #[test]
    fn imageio_converts_in_process_and_caps_the_longest_edge() {
        let dir = tempfile::TempDir::new().unwrap();
        let source_dir = dir.path().join("source");
        let cache = dir.path().join("cache");
        std::fs::create_dir(&source_dir).unwrap();
        let source = source_dir.join("wide.heic");
        heic_fixture(&source, 2100, 1000);
        let original = std::fs::read(&source).unwrap();
        let output = convert_heic_to_jpeg(&source, &cache).expect("ImageIO 应能转换真实 HEIC");
        assert_ne!(output, source);
        assert_eq!(std::fs::read(&source).unwrap(), original, "原文件必须保留");
        assert_eq!(
            std::fs::read_dir(&source_dir).unwrap().count(),
            2,
            "源目录只留 HEIC 与夹具 PNG"
        );
        let jpeg = std::fs::read(&output).unwrap();
        assert_eq!(jpeg_dimensions(&jpeg), (2048, 975));
        let cached_mtime = std::fs::metadata(&output).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(convert_heic_to_jpeg(&source, &cache).unwrap(), output);
        assert_eq!(
            std::fs::metadata(&output).unwrap().modified().unwrap(),
            cached_mtime,
            "命中缓存后不得重新编码覆盖"
        );
        std::fs::write(&output, &jpeg[..32]).unwrap();
        assert_eq!(convert_heic_to_jpeg(&source, &cache).unwrap(), output);
        assert_eq!(
            jpeg_dimensions(&std::fs::read(&output).unwrap()),
            (2048, 975),
            "截断缓存必须重编码"
        );
        assert_eq!(
            std::fs::read_dir(&cache).unwrap().count(),
            1,
            "同一 HEIC 复用缓存，不逐次累积"
        );
    }

    #[test]
    fn corrupt_or_disguised_heic_errors_strictly_without_output() {
        let dir = tempfile::TempDir::new().unwrap();
        let cache = dir.path().join("cache");
        let source = dir.path().join("broken.heic");
        std::fs::write(&source, b"this is not an image").unwrap();
        assert!(convert_heic_to_jpeg(&source, &cache).is_err());
        assert_eq!(std::fs::read(&source).unwrap(), b"this is not an image");
        assert!(!cache.join("broken.jpg").exists());

        std::fs::write(&source, png_fixture(2, 2)).unwrap();
        assert!(
            matches!(
                convert_heic_to_jpeg(&source, &cache),
                Err(HeicError::NotHeic(_))
            ),
            "PNG 改名 .heic 必须被内容校验拒绝"
        );
    }

    #[test]
    fn inaccessible_source_is_an_error_not_a_fake_success() {
        let dir = tempfile::TempDir::new().unwrap();
        let missing = dir.path().join("missing.heic");
        assert!(convert_heic_to_jpeg(&missing, &dir.path().join("cache")).is_err());
    }

    #[test]
    fn heic_signature_accepts_real_brands_and_rejects_other_iso_bmff() {
        let mut bytes = b"\x00\x00\x00\x18ftypheic\0\0\0\0heicmif1".to_vec();
        assert!(has_heic_signature(&bytes));
        bytes[12..16].copy_from_slice(b"avif");
        bytes[16..20].copy_from_slice(b"mif1");
        bytes[20..24].copy_from_slice(b"avif");
        assert!(has_heic_signature(&bytes), "兼容品牌 mif1 可承载 HEIC");
        bytes[8..12].copy_from_slice(b"xxxx");
        bytes[16..20].copy_from_slice(b"xxxx");
        assert!(!has_heic_signature(&bytes));
        assert!(!has_heic_signature(b"not an iso bmff file"));
    }

    #[test]
    fn conversion_source_uses_orientation_transform_white_floor_and_no_subprocess() {
        let src = include_str!("macos_heic.rs");
        let prod = &src[..src.find("mod tests {").unwrap_or(src.len())];
        assert!(prod.contains("kCGImageSourceCreateThumbnailWithTransform"));
        assert!(prod.contains("kCGImageSourceThumbnailMaxPixelSize"));
        assert!(prod.contains("kCGImageDestinationBackgroundColor"));
        assert!(prod.contains("CGColorCreateSRGB(1.0, 1.0, 1.0, 1.0)"));
        assert!(
            prod.contains("has_heic_signature"),
            "不能只凭扩展名把改名图片当 HEIC"
        );
        assert!(
            prod.contains("Sha256::digest"),
            "缓存名必须按源文件身份稳定生成"
        );
        assert!(
            !prod.contains("or_else(|_| Ok(source"),
            "转换失败不得静默回退成未转换的 HEIC"
        );
        assert!(!prod.contains("Command::new"));
        assert_eq!(
            prod.matches("kCGImageSourceCreateThumbnailWithTransform,")
                .count(),
            1
        );
        assert_eq!(
            prod.matches("kCGImageDestinationBackgroundColor,").count(),
            1
        );
    }
}
