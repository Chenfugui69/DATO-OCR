//! 小条摆在输入框的哪一边。纯函数，单位都是屏幕物理像素。
//!
//! 默认放右边：下面那块地方归浏览器和密码管理器的提示，挤在一起谁都点不好。一排小格子的右边常常就是网页的边，
//! 而且眼睛从第一格往后走，放在整排上面、和第一格对齐。哪边都不能压住输入框。

use crate::platform::PhysicalRect;

/// 小条从哪一头长：展开列表时另一头不动
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Grow {
    Down,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub panel: PhysicalRect,
    pub grow: Grow,
}

/// `field` 输入框（一排小格子是整排），`size` 小条现在的大小，`tallest` 展开后最多多高，`area` 这块屏能用的地方
pub fn place(field: PhysicalRect, size: (u32, u32), tallest: u32, gap: i32, area: PhysicalRect, cells: bool) -> Placed {
    let (w, h) = (size.0 as i32, size.1 as i32);
    let tallest = (tallest as i32).max(h);
    let clamp = |v: i32, low: i32, high: i32| v.clamp(low, high.max(low));
    let at = |x: i32, y: i32, grow: Grow| Placed { panel: PhysicalRect::new(x, y, size.0, size.1), grow };

    // 右边：上下居中
    let right = || {
        let x = field.right() + gap;
        (x + w <= area.right()).then(|| {
            let y = clamp(field.y + (field.height as i32 - h) / 2, area.y, area.bottom() - h);
            at(x, y, if y + tallest <= area.bottom() { Grow::Down } else { Grow::Up })
        })
    };
    let x = clamp(field.x, area.x, area.right() - w);
    let above = || (field.y - gap - h >= area.y).then(|| at(x, field.y - gap - h, Grow::Up));
    let below = || (field.bottom() + gap + h <= area.bottom()).then(|| at(x, field.bottom() + gap, Grow::Down));

    let found = if cells { above().or_else(right) } else { right().or_else(above) };
    found.or_else(below).unwrap_or_else(|| {
        // 输入框把整块屏都占了：贴着屏幕右下角
        at(area.right() - w, area.bottom() - h, Grow::Up)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: PhysicalRect = PhysicalRect::new(0, 50, 1600, 950);
    const SIZE: (u32, u32) = (300, 56);

    fn put(field: PhysicalRect, cells: bool) -> Placed {
        let placed = place(field, SIZE, 260, 8, AREA, cells);
        assert!(placed.panel.intersect(&field).is_none(), "压住了输入框：{placed:?}");
        assert!(placed.panel.intersect(&AREA) == Some(placed.panel), "伸出屏幕了：{placed:?}");
        placed
    }

    #[test]
    fn beside_the_field_when_there_is_room() {
        let p = put(PhysicalRect::new(600, 400, 280, 40), false);
        assert_eq!(p, Placed { panel: PhysicalRect::new(888, 392, 300, 56), grow: Grow::Down });
    }

    #[test]
    fn above_when_the_right_is_full() {
        let p = put(PhysicalRect::new(1250, 400, 320, 40), false);
        assert_eq!((p.panel.x, p.panel.y, p.grow), (1250, 336, Grow::Up));
        // 靠着右边：往左收，不伸出去
        assert_eq!(put(PhysicalRect::new(1500, 400, 90, 40), false).panel.x, 1300);
    }

    #[test]
    fn below_as_the_last_resort() {
        let p = put(PhysicalRect::new(100, 60, 1480, 40), false);
        assert_eq!((p.panel.y, p.grow), (108, Grow::Down));
    }

    #[test]
    fn cells_go_above_the_whole_row() {
        let p = put(PhysicalRect::new(500, 400, 330, 56), true);
        assert_eq!((p.panel.x, p.panel.y, p.grow), (500, 336, Grow::Up));
        // 上面没地方：右边
        assert_eq!(put(PhysicalRect::new(500, 60, 330, 56), true).panel.x, 838);
    }

    #[test]
    fn grows_up_near_the_bottom() {
        let p = put(PhysicalRect::new(600, 900, 280, 40), false);
        assert_eq!(p.grow, Grow::Up);
        let p = put(PhysicalRect::new(600, 985, 280, 40), false);
        assert_eq!(p.panel.bottom(), AREA.bottom());
    }

    /// 副屏在主屏左边、上边：坐标是负的
    #[test]
    fn works_on_a_screen_with_negative_coordinates() {
        let area = PhysicalRect::new(-1920, -200, 1920, 1080);
        let p = place(PhysicalRect::new(-400, 100, 380, 40), SIZE, 260, 8, area, false);
        assert_eq!((p.panel.x, p.panel.y), (-400, 36));
    }

    #[test]
    fn a_field_as_big_as_the_screen_still_gets_an_answer() {
        let p = place(AREA, SIZE, 260, 8, AREA, false);
        assert_eq!((p.panel.right(), p.panel.bottom()), (AREA.right(), AREA.bottom()));
    }
}
