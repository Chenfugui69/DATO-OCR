//! 拼图编辑只保留每块已裁剪、已打码的像素。前端传回摆放次序和位置，
//! 原始尺寸、背景和留边由本次文档决定，拖到原点左边或上方也不会裁图。

use std::io::{BufRead, BufReader, Cursor, Read, Seek};
use std::path::Path;
use std::sync::Arc;

use image::{codecs::png::PngDecoder, DynamicImage, ImageDecoder, Limits, RgbaImage};
use serde::{Deserialize, Serialize};

use crate::clipboard::MAX_IMAGE_PIXELS;
use crate::error::{AppError, AppResult};
use crate::imaging::{crop_collage_piece, paste_collage_piece, png_density, CollagePiece};
use crate::library;
use crate::platform::PhysicalRect;
use crate::settings::CollageSettings;
use crate::storage::screenshots::{self, Shot};
use crate::storage::Db;

use super::{EditorDoc, EditorFinish};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Piece {
    pub image_id: String,
    rect: PhysicalRect,
    #[serde(skip)]
    pub image: Arc<RgbaImage>,
    #[serde(skip)]
    cut: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Collage {
    pub pieces: Vec<Piece>,
    fill: [u8; 4],
    padding: u32,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Placement {
    index: usize,
    x: i32,
    y: i32,
}

/// 第一张是当前编辑中的底图。其余只接受截图库记录编号，不能直接指定路径。
const MAX_ADDITIONS: usize = 9;

pub(super) fn check_ids(ids: &[i64], current: Option<i64>) -> AppResult<()> {
    if ids.is_empty()
        || ids.len() > MAX_ADDITIONS
        || ids.iter().enumerate().any(|(i, &id)| {
            id <= 0 || Some(id) == current || ids[..i].contains(&id)
        })
    {
        return Err(AppError::msg("图片已失效，请重新添加"));
    }
    Ok(())
}

fn invalid() -> AppError {
    AppError::msg("图片读不出来")
}

/// 两种来源都是 PNG。分配输出之前检查文件头，杜绝小缩略图冒充原图或错误尺寸撑爆内存。
fn read_png(reader: impl BufRead + Seek, max: (u32, u32), exact: bool) -> AppResult<RgbaImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(max.0);
    limits.max_image_height = Some(max.1);
    limits.max_alloc = Some(MAX_IMAGE_PIXELS * 4);
    let decoder = PngDecoder::with_limits(reader, limits)?;
    if (exact && decoder.dimensions() != max)
        || decoder.total_bytes() > MAX_IMAGE_PIXELS * 4
        || decoder.is_apng()?
    {
        return Err(invalid());
    }
    Ok(DynamicImage::from_decoder(decoder)?.into_rgba8())
}

/// 图库里的原图，和它自己是按几倍截的（说不清是 None）
fn read_original(root: &Path, shot: &Shot, size: (u32, u32)) -> AppResult<(RgbaImage, Option<f64>)> {
    let rel = &shot.file_path;
    if !rel.starts_with("screenshots/")
        || rel.contains(['\\', ':'])
        || rel.split('/').any(|part| matches!(part, "" | "." | ".."))
        || !rel.ends_with(".png")
        || rel.ends_with(".thumb.png")
        || shot.thumb_path.as_ref() == Some(rel)
    {
        return Err(invalid());
    }
    let missing = |_| AppError::msg("图片文件丢失");
    let path = root.join(rel).canonicalize().map_err(missing)?;
    if !path.starts_with(root.join("screenshots")) {
        return Err(invalid());
    }
    let mut file = std::fs::File::open(path).map_err(missing)?;
    let info = file.metadata()?;
    if !info.is_file() || shot.size_bytes <= 0 || info.len() != shot.size_bytes as u64 {
        return Err(invalid());
    }
    // 分辨率写在文件开头，不用为它把整个文件读进内存
    let mut head = Vec::new();
    file.by_ref().take(4096).read_to_end(&mut head)?;
    file.rewind()?;
    let own_scale = library::own_scale(png_density(&head).unwrap_or(1.0));
    Ok((read_png(BufReader::new(file), size, true)?, own_scale))
}

/// 先算总像素和初始画布，再去读文件。横排的空白过大时尝试竖排，不拉伸或裁切原图。
fn layout(sizes: &[(u32, u32)], padding: u32) -> AppResult<Vec<PhysicalRect>> {
    let mut total = 0u64;
    for &(w, h) in sizes {
        if w == 0 || h == 0 {
            return Err(invalid());
        }
        total = total.saturating_add(u64::from(w) * u64::from(h));
        if total > MAX_IMAGE_PIXELS {
            return Err(AppError::msg("图片太大"));
        }
    }
    // 每边至少 1 像素，所以下面的宽高累加都不会超过总像素上限。
    for horizontal in [true, false] {
        let (mut w, mut h) = (0u32, 0u32);
        let mut rects = Vec::with_capacity(sizes.len());
        for &(width, height) in sizes {
            let (x, y) = if horizontal { (w, 0) } else { (0, h) };
            rects.push(PhysicalRect::new(x as i32, y as i32, width, height));
            w = w.max(x + width);
            h = h.max(y + height);
        }
        let pad = u64::from(padding) * 2;
        if (u64::from(w) + pad).saturating_mul(u64::from(h) + pad) <= MAX_IMAGE_PIXELS {
            return Ok(rects);
        }
    }
    Err(AppError::msg("图片太大"))
}

impl Collage {
    /// 编辑中的图（连同画好的标注）和从图库选的几张拼到一起。第二个值是它们是按几倍截的，几张不一样、说不清是 None
    pub(super) fn from_editor(
        db: &Db,
        root: &Path,
        doc: &EditorDoc,
        mut base: Arc<RgbaImage>,
        meta: &EditorFinish,
        annotation: &[u8],
        mut look: CollageSettings,
    ) -> AppResult<(Self, Option<f64>)> {
        check_ids(&meta.shot_ids, doc.screenshot_id)?;
        if doc.collage.is_some() || meta.placements.is_some() || base.dimensions() != (doc.width, doc.height) {
            return Err(invalid());
        }
        let shots: Vec<Shot> = db.with(|c| {
            meta.shot_ids.iter().map(|&id| screenshots::get(c, id)).collect()
        })?;
        let mut sizes = vec![base.dimensions()];
        for shot in &shots {
            if !matches!(shot.kind.as_str(), "normal" | "longshot") {
                return Err(invalid());
            }
            sizes.push((
                u32::try_from(shot.width).map_err(|_| invalid())?,
                u32::try_from(shot.height).map_err(|_| invalid())?,
            ));
        }
        look.sanitize();
        let padding = (f64::from(look.padding) * doc.density).round() as u32;
        let rects = layout(&sizes, padding)?;
        // 标注层和坐标必须一起提交；绝不在解码失败时退回到未经打码的原图。
        match (meta.annotation_at, annotation.is_empty()) {
            (None, true) => {}
            (Some((x, y)), false) if x >= 0 && y >= 0 && (x as u32) < doc.width && (y as u32) < doc.height => {
                let remaining = (doc.width - x as u32, doc.height - y as u32);
                let ink = read_png(Cursor::new(annotation), remaining, false)?;
                image::imageops::overlay(Arc::make_mut(&mut base), &ink, i64::from(x), i64::from(y));
            }
            _ => return Err(invalid()),
        }
        let root = root.canonicalize()?;
        let piece = |rect, image: Arc<RgbaImage>| Piece {
            image_id: format!("editor-part-{}", uuid::Uuid::new_v4().simple()),
            rect,
            cut: crate::imaging::has_alpha(&image),
            image,
        };
        let mut pieces = vec![piece(rects[0], base)];
        let mut own_scale = doc.own_scale;
        for (i, shot) in shots.iter().enumerate() {
            let (image, scale) = read_original(&root, shot, sizes[i + 1])?;
            own_scale = own_scale.filter(|_| scale == own_scale);
            pieces.push(piece(rects[i + 1], Arc::new(image)));
        }
        let parts = Self {
            pieces,
            fill: look.rgba(),
            padding,
        };
        Ok((parts, own_scale))
    }

    pub fn prepare(
        screen: &RgbaImage,
        frames: &[CollagePiece],
        layer: Option<(&RgbaImage, (i32, i32))>,
        fill: [u8; 4],
        padding: u32,
    ) -> AppResult<Self> {
        let bounds = PhysicalRect::new(0, 0, screen.width(), screen.height());
        let mut pieces = Vec::new();
        let mut pixels = 0;
        for &(rect, shape) in frames {
            let Some(rect) = rect.intersect(&bounds) else {
                continue;
            };
            // 重叠选区也要各留一份。上限和剪贴板一致，避免多个全屏块耗尽内存。
            pixels += rect.area();
            if pixels > MAX_IMAGE_PIXELS {
                return Err(AppError::msg("图片太大"));
            }
            pieces.push(Piece {
                image_id: format!("editor-part-{}", uuid::Uuid::new_v4().simple()),
                rect,
                image: Arc::new(crop_collage_piece(screen, (rect, shape), layer)?),
                cut: shape.is_some_and(|s| s.len() >= 3),
            });
        }
        if pieces.len() < 2 {
            return Err(AppError::msg("选区在画面之外"));
        }
        let collage = Self {
            pieces,
            fill,
            padding,
        };
        // 初始画布过大时保留截图遮罩，用户可缩小选区再试。
        collage.size()?;
        Ok(collage)
    }

    pub fn original(&self) -> Vec<Placement> {
        self.pieces
            .iter()
            .enumerate()
            .map(|(index, p)| Placement {
                index,
                x: p.rect.x,
                y: p.rect.y,
            })
            .collect()
    }

    fn bounds(&self, order: &[Placement]) -> AppResult<(i64, i64, u32, u32)> {
        let invalid = || AppError::msg("选区为空");
        if order.len() != self.pieces.len() || order.is_empty() {
            return Err(invalid());
        }
        let mut seen = vec![false; order.len()];
        let (mut left, mut top) = (i64::MAX, i64::MAX);
        let (mut right, mut bottom) = (i64::MIN, i64::MIN);
        for &Placement { index, x, y } in order {
            let p = self.pieces.get(index).ok_or_else(invalid)?;
            if seen[index] {
                return Err(invalid());
            }
            seen[index] = true;
            let (x, y) = (i64::from(x), i64::from(y));
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + i64::from(p.rect.width));
            bottom = bottom.max(y + i64::from(p.rect.height));
        }
        let pad = i64::from(self.padding);
        let (w, h) = (right - left + pad * 2, bottom - top + pad * 2);
        if w.saturating_mul(h) > MAX_IMAGE_PIXELS as i64 {
            return Err(AppError::msg("图片太大"));
        }
        Ok((left - pad, top - pad, w as u32, h as u32))
    }

    pub fn size(&self) -> AppResult<(u32, u32)> {
        let (_, _, w, h) = self.bounds(&self.original())?;
        Ok((w, h))
    }

    pub fn render(&self, order: &[Placement]) -> AppResult<RgbaImage> {
        let (left, top, w, h) = self.bounds(order)?;
        let mut out = RgbaImage::from_pixel(w, h, image::Rgba(self.fill));
        for &Placement { index, x, y } in order {
            let piece = &self.pieces[index];
            let (x, y) = (i64::from(x) - left, i64::from(y) - top);
            if piece.cut {
                // 图库 PNG 还可能带半透明像素。按预览的叠放顺序混合，不能把下面的图挖空。
                image::imageops::overlay(&mut out, piece.image.as_ref(), x, y);
            } else {
                paste_collage_piece(&mut out, &piece.image, x as usize, y as usize, false);
            }
        }
        Ok(out)
    }
}

/// 测试用的截图库：放在临时目录里，用完就删
#[cfg(test)]
pub(super) mod fixture {
    use super::*;
    use crate::imaging::{encode_png, with_density};
    use crate::storage::screenshots::NewShot;

    pub struct Library {
        pub root: std::path::PathBuf,
        pub db: Db,
    }

    impl Library {
        pub fn new() -> AppResult<Self> {
            let root = std::env::temp_dir().join(format!("dato-collage-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(root.join("screenshots"))?;
            Ok(Self { root, db: Db::open_in_memory()? })
        }

        /// 放一张 2×1 的，返回编号
        pub fn add(&self, file: &str, red: u8, scale: f64) -> AppResult<i64> {
            let file_path = format!("screenshots/{file}.png");
            let image = RgbaImage::from_pixel(2, 1, image::Rgba([red, 0, 0, 255]));
            let bytes = with_density(encode_png(&image)?, scale);
            std::fs::write(self.root.join(&file_path), &bytes)?;
            let shot = NewShot {
                file_path, thumb_path: None, width: 2, height: 1, size_bytes: bytes.len() as u64,
                kind: "normal".into(), source_app: None, has_annotations: false,
            };
            self.db.with(|c| screenshots::insert(c, &shot))
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn editor_limits_cover_inputs_padding_and_the_initial_canvas() {
        assert!(check_ids(&[9, 8, 7, 6, 5, 4, 3, 2, 1], Some(10)).is_ok());
        for bad in [&[][..], &[1, 1], &[0], &[-1], &[2, 10], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 11]] {
            assert!(check_ids(bad, Some(10)).is_err());
        }
        assert!(layout(&[(1, 0), (3, 1)], 0).is_err());
        assert!(layout(&[(10_000, 8_000), (1, 1)], 0).is_err());
        assert!(layout(&[(1, 40_000), (40_000, 1)], 0).is_err());
        assert!(layout(&[(2, 2), (1, 1)], u32::MAX).is_err());
        let rects = layout(&[(5_000, 9_000), (5_000, 50)], 0).unwrap();
        assert_eq!(rects[1], PhysicalRect::new(0, 9_000, 5_000, 50));
    }

    #[test]
    fn editor_uses_library_originals_in_selection_order_and_protects_the_source() -> AppResult<()> {
        use crate::editor::Source;
        use crate::imaging::encode_png;
        use std::fs;
        let lib = fixture::Library::new()?;
        let (root, db) = (&lib.root, &lib.db);
        let (a, b) = (lib.add("a", 40, 1.0)?, lib.add("b", 90, 2.0)?);
        let src = Arc::new(RgbaImage::from_pixel(2, 1, Rgba([5, 5, 5, 255])));
        let doc = crate::editor::document((2, 1), Source::shot(Some(25), 2.0));
        let mut meta: EditorFinish = serde_json::from_value(serde_json::json!({
            "docId": doc.id, "action": "collage", "shotIds": [b, a], "annotationAt": [1, 0]
        }))?;
        let prepare = |meta: &EditorFinish, ink: &[u8]| Collage::from_editor(
            db, root, &doc, src.clone(), meta, ink, CollageSettings::default(),
        );
        let ink = encode_png(&RgbaImage::from_pixel(1, 1, Rgba([77, 77, 77, 255])))?;
        let (parts, own_scale) = prepare(&meta, &ink)?;
        // a 没写过倍率，几张拼起来就说不清了
        assert_eq!(own_scale, None);
        meta.shot_ids = vec![b];
        assert_eq!(prepare(&meta, &ink)?.1, Some(2.0));
        meta.shot_ids = vec![b, a];
        let out = parts.render(&parts.original())?;
        assert_eq!(out.dimensions(), (6, 1));
        assert_eq!(out.pixels().map(|p| p[0]).collect::<Vec<_>>(), [5, 77, 90, 90, 40, 40]);
        assert_eq!(src.get_pixel(1, 0)[0], 5);
        assert!(prepare(&meta, &[]).is_err());
        assert!(prepare(&meta, &ink[..5]).is_err());
        meta.annotation_at = None;
        assert!(prepare(&meta, &ink).is_err());
        let original = db.with(|c| screenshots::get(c, a))?;
        let dir = root.canonicalize()?;
        assert!(read_original(&dir, &original, (3, 1)).is_err());
        let mut bad = original.clone();
        bad.file_path = "screenshots/../screenshots/a.png".into();
        assert!(read_original(&dir, &bad, (2, 1)).is_err());
        db.with(|c| {
            c.execute("UPDATE screenshots SET kind = 'gif' WHERE id = ?1", [a])?;
            Ok(())
        })?;
        assert!(prepare(&meta, &[]).is_err());
        fs::remove_file(root.join("screenshots/b.png"))?;
        meta.shot_ids = vec![b];
        assert!(prepare(&meta, &[]).is_err());
        meta.shot_ids = vec![99];
        assert!(prepare(&meta, &[]).is_err());
        Ok(())
    }

    fn fixture() -> Collage {
        let frame = RgbaImage::from_fn(6, 4, |x, y| Rgba([x as u8, y as u8, 0, 0]));
        let pieces = [
            (PhysicalRect::new(0, 0, 2, 1), None),
            (PhysicalRect::new(3, 1, 3, 3), None),
        ];
        let ink = RgbaImage::from_pixel(1, 1, Rgba([80, 80, 80, 255]));
        Collage::prepare(&frame, &pieces, Some((&ink, (1, 0))), [255, 255, 255, 0], 1).unwrap()
    }

    #[test]
    fn smaller_piece_above_larger_keeps_redaction_and_padding() {
        let collage = fixture();
        let mut order = collage.original();
        order[0].x = -3;
        order[0].y = -1;
        order[1].x = -3;
        order[1].y = 0;
        let result = collage.render(&order).unwrap();
        assert_eq!(result.dimensions(), (5, 6));
        assert_eq!(result.get_pixel(2, 1).0, [80, 80, 80, 255]);
        assert_eq!(result.get_pixel(2, 2).0, [4, 1, 0, 255]);
        assert_eq!(result.get_pixel(3, 1).0, [255, 255, 255, 0]);
        assert_eq!(result.get_pixel(0, 1).0, [255, 255, 255, 0]);
    }

    #[test]
    fn untouched_layout_matches_capture_including_freehand_holes() {
        let screen = RgbaImage::from_fn(10, 10, |x, y| Rgba([x as u8, y as u8, 0, 1]));
        let triangle = [[0., 0.], [7., 0.], [0., 7.]];
        let parts = [
            (PhysicalRect::new(3, 3, 6, 6), None),
            (PhysicalRect::new(0, 0, 7, 7), Some(triangle.as_slice())),
        ];
        let fill = [255, 255, 255, 255];
        let collage = Collage::prepare(&screen, &parts, None, fill, 2).unwrap();
        let (expected, _) = crate::imaging::collage(&screen, &parts, None, fill, 2).unwrap();
        assert_eq!(collage.render(&collage.original()).unwrap(), expected);
        let mut reordered = collage.original();
        reordered[0].x = 0;
        reordered[0].y = 0;
        let moved = collage.render(&reordered).unwrap();
        assert_eq!(moved.get_pixel(2, 2).0, [0, 0, 0, 255]);
        assert_eq!(moved.get_pixel(7, 7).0, [8, 8, 0, 255]);
        reordered.reverse();
        assert_eq!(
            collage.render(&reordered).unwrap().get_pixel(2, 2).0,
            [3, 3, 0, 255]
        );
    }

    #[test]
    fn malformed_placements_and_giant_gaps_are_rejected_before_allocating() {
        let collage = fixture();
        let mut order = collage.original();
        assert!(collage.render(&order[..1]).is_err());
        order[0].index = 1;
        assert!(collage.render(&order).is_err());
        order[0].index = 12;
        assert!(collage.render(&order).is_err());
        order[0] = Placement {
            index: 0,
            x: i32::MIN,
            y: i32::MAX,
        };
        order[1] = Placement {
            index: 1,
            x: i32::MAX,
            y: i32::MIN,
        };
        assert!(collage.render(&order).is_err());
    }
}
