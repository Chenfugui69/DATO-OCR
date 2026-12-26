//! 拼图编辑只保留每块已裁剪、已打码的像素。前端传回摆放次序和位置，
//! 原始尺寸、背景和留边由本次文档决定，拖到原点左边或上方也不会裁图。

use std::sync::Arc;

use image::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::clipboard::MAX_IMAGE_PIXELS;
use crate::error::{AppError, AppResult};
use crate::imaging::{crop_collage_piece, paste_collage_piece, CollagePiece};
use crate::platform::PhysicalRect;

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

impl Collage {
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
            paste_collage_piece(
                &mut out,
                &piece.image,
                (i64::from(x) - left) as usize,
                (i64::from(y) - top) as usize,
                piece.cut,
            );
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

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
