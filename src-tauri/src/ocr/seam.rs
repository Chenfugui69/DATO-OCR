//! 高的图切成上下几块分别识字，相邻两块重叠一截。重叠区里的行两块都会认到，这里定每一行留哪一份。

/// 一行字在整张图里的位置。斜着的一行外框很高，`middle`、`height` 按字本身算
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub middle: f64,
    pub height: f64,
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
}

/// 切出来的一块：整张图里从哪到哪，认到了哪些行
pub struct Tile<T> {
    pub top: f64,
    pub bottom: f64,
    pub lines: Vec<T>,
}

/// 块里认到的一行，和最后留不留它
struct Seen<T> {
    at: Span,
    line: T,
    kept: bool,
}

/// 中心离接缝不超过行高的四分之一、也不超过重叠区的十二分之一，才算压着接缝
const NEAR: f64 = 1.0 / 4.0;
const NEAR_MAX: f64 = 1.0 / 12.0;
/// 离块边不到行高的这么多，算是被切掉了一截
const CUT: f64 = 0.1;

/// 几块拼成一份，从上到下。每一行归哪块，看中心在接缝（重叠区正中间）哪一边；压着接缝的见 [`settle`]
pub fn share<T>(tiles: Vec<Tile<T>>, span: impl Fn(&T) -> Span) -> Vec<T> {
    // 每条接缝上的重叠区：从哪到哪
    let overlaps: Vec<(f64, f64)> = tiles.windows(2).map(|t| (t[1].top, t[0].bottom)).collect();
    let mut found: Vec<Vec<Seen<T>>> = Vec::with_capacity(tiles.len());
    for (i, tile) in tiles.into_iter().enumerate() {
        let from = if i == 0 { f64::NEG_INFINITY } else { center(overlaps[i - 1]) };
        let to = overlaps.get(i).map_or(f64::INFINITY, |o| center(*o));
        let seen = |line| {
            let at = span(&line);
            Seen { at, line, kept: at.middle >= from && at.middle < to }
        };
        found.push(tile.lines.into_iter().map(seen).collect());
    }
    for (i, overlap) in overlaps.into_iter().enumerate() {
        let (above, below) = found.split_at_mut(i + 1);
        settle([&mut above[i], &mut below[0]], overlap);
    }
    found.into_iter().flatten().filter(|s| s.kept).map(|s| s.line).collect()
}

/// 同一行两块量出来的位置会差几个像素。正好压着接缝时，两边可能都收下（重复），也可能都当成对方的（丢了）：
/// 重复的只留一份，丢了的补回来。`tiles` 是上下两块
fn settle<T>(tiles: [&mut [Seen<T>]; 2], overlap: (f64, f64)) {
    let cut = |side: usize, s: &Span| [overlap.1 - s.bottom, s.top - overlap.0][side] <= s.height * CUT;
    let same = |tiles: &[&mut [Seen<T>]; 2], i: usize, j: usize| {
        let (a, b) = (&tiles[0][i].at, &tiles[1][j].at);
        same_line(a, b) && !two_lines(tiles[0], tiles[1], a, b)
    };
    for i in 0..tiles[0].len() {
        for j in 0..tiles[1].len() {
            if !(tiles[0][i].kept && tiles[1][j].kept && same(&tiles, i, j)) {
                continue;
            }
            // 只有一份被块边切到的，留另一份；不然留更宽的，差不多宽留上面的
            let (a, b) = (tiles[0][i].at, tiles[1][j].at);
            let (cut_a, cut_b) = (cut(0, &a), cut(1, &b));
            let upper = if cut_a == cut_b { wider(&a, &b) } else { cut_b };
            let (best, other) = if upper { (&a, &b) } else { (&b, &a) };
            // 去掉的那份要是多出一截，或者两份各被切掉一头，就都留着，免得丢字
            if covers(best, other) && (!(cut_a && cut_b) || covers(other, best)) {
                tiles[usize::from(upper)][if upper { j } else { i }].kept = false;
            }
        }
    }
    // 两边都没收下的：先看上面那块的，再看下面那块的
    for (side, other) in [(0, 1), (1, 0)] {
        for i in 0..tiles[side].len() {
            let Seen { at, kept, .. } = tiles[side][i];
            let near = (at.middle - center(overlap)).abs() <= (at.height * NEAR).min((overlap.1 - overlap.0) * NEAR_MAX);
            if kept || !near || cut(side, &at) {
                continue;
            }
            let theirs: Vec<usize> = (0..tiles[other].len())
                .filter(|&j| tiles[other][j].kept && if side == 0 { same(&tiles, i, j) } else { same(&tiles, j, i) })
                .collect();
            // 对方收下了一大半的不用补；只收下一小截的，换成这一整行
            let have: f64 = theirs.iter().map(|&j| shared(at.across(), tiles[other][j].at.across())).sum();
            if have > (at.right - at.left) * 0.5 {
                continue;
            }
            tiles[side][i].kept = true;
            for j in theirs {
                tiles[other][j].kept = !covers(&at, &tiles[other][j].at);
            }
        }
    }
}

impl Span {
    fn across(&self) -> (f64, f64) {
        (self.left, self.right)
    }

    fn rows(&self) -> (f64, f64) {
        (self.middle - self.height / 2.0, self.middle + self.height / 2.0)
    }
}

fn center(range: (f64, f64)) -> f64 {
    (range.0 + range.1) / 2.0
}

fn shared(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.1.min(b.1) - a.0.max(b.0)).max(0.0)
}

/// 重叠超过短的那个的一半
fn overlaps(a: (f64, f64), b: (f64, f64)) -> bool {
    shared(a, b) > (a.1 - a.0).min(b.1 - b.0) * 0.5
}

/// 两块各认到的一行，位置上是不是同一行：竖着、横着都重叠过半
fn same_line(a: &Span, b: &Span) -> bool {
    overlaps(a.rows(), b.rows()) && overlaps(a.across(), b.across())
}

/// 挨得很近的两行（密排、上标下标）光看重叠会当成一行。它们总有一块两行都认到了：
/// `a` 那块里另有一行叠在它上下、和 `b` 更对得上，或者反过来，就是两行
fn two_lines<T>(of_a: &[Seen<T>], of_b: &[Seen<T>], a: &Span, b: &Span) -> bool {
    let closer = |lines: &[Seen<T>], mine: &Span, other: &Span| {
        lines.iter().any(|l| {
            (l.at.middle - other.middle).abs() < (mine.middle - other.middle).abs()
                && overlaps(l.at.across(), mine.across())
                && same_line(&l.at, other)
        })
    };
    closer(of_a, a, b) || closer(of_b, b, a)
}

/// 半个字多大，差得比它少的不算差。竖着排的一行按宽算
fn half_letter(a: &Span, b: &Span) -> f64 {
    let letter = |s: &Span| if s.height > (s.right - s.left) * 1.5 { s.right - s.left } else { s.height };
    letter(a).min(letter(b)) / 2.0
}

fn wider(a: &Span, b: &Span) -> bool {
    a.right - a.left + half_letter(a, b) >= b.right - b.left
}

/// `small` 上下左右都没伸出 `big` 半个字
fn covers(big: &Span, small: &Span) -> bool {
    let slack = half_letter(big, small);
    let inside = |big: (f64, f64), small: (f64, f64)| small.0 >= big.0 - slack && small.1 <= big.1 + slack;
    inside(big.across(), small.across()) && inside(big.rows(), small.rows())
}

#[cfg(test)]
mod tests {
    use super::{share, Span, Tile};

    /// 文字、左边、中心、宽、高
    type Line = (&'static str, f64, f64, f64, f64);

    /// 上面那块 0–1320，下面那块 1080–2400，接缝在 1200
    fn split(upper: &[Line], lower: &[Line]) -> Vec<&'static str> {
        let tiles = vec![
            Tile { top: 0.0, bottom: 1320.0, lines: upper.to_vec() },
            Tile { top: 1080.0, bottom: 2400.0, lines: lower.to_vec() },
        ];
        let span = |&(_, x, middle, w, height): &Line| Span {
            middle,
            height,
            top: middle - height / 2.0,
            bottom: middle + height / 2.0,
            left: x,
            right: x + w,
        };
        share(tiles, span).into_iter().map(|l| l.0).collect()
    }

    #[test]
    fn a_line_both_tiles_give_away_is_kept_once() {
        // 上面量到 1201.9，下面量到 1198.0，都当成对方的：补一份，夹在上下两块之间
        let out = split(
            &[("一", 40.0, 1150.0, 600.0, 36.0), ("二", 40.0, 1201.9, 600.0, 36.0), ("三", 40.0, 1250.0, 600.0, 36.0)],
            &[("一'", 40.0, 1151.0, 600.0, 36.0), ("二'", 40.0, 1198.0, 600.0, 36.0), ("三'", 40.0, 1250.0, 600.0, 36.0)],
        );
        assert_eq!(out, ["一", "二", "三'"]);
        // 同一排的两列都漏了，各补各的
        let out = split(
            &[("左", 40.0, 1201.0, 300.0, 36.0), ("右", 500.0, 1200.5, 300.0, 36.0)],
            &[("左'", 40.0, 1199.0, 300.0, 36.0), ("右'", 500.0, 1199.5, 300.0, 36.0)],
        );
        assert_eq!(out, ["左", "右"]);
        // 只有一块认出来了，它又当成是对方的
        assert_eq!(split(&[("上", 40.0, 1203.0, 600.0, 36.0)], &[]), ["上"]);
        assert_eq!(split(&[], &[("下", 40.0, 1197.0, 600.0, 36.0)]), ["下"]);
        // 离接缝远的不补：那是对方漏认的，原来也没有
        assert!(split(&[("远", 40.0, 1230.0, 600.0, 36.0)], &[]).is_empty());
    }

    #[test]
    fn a_line_both_tiles_keep_is_kept_once() {
        let at = |text, x, middle, w| (text, x, middle, w, 36.0);
        // 只有一块收下的原样；两边都收下的，差不多宽留上面的，下面的明显更宽就留下面的
        assert_eq!(split(&[at("上", 40.0, 1198.0, 600.0)], &[at("下", 40.0, 1199.0, 600.0)]), ["上"]);
        assert_eq!(split(&[at("上", 40.0, 1201.0, 600.0)], &[at("下", 40.0, 1202.0, 600.0)]), ["下"]);
        assert_eq!(split(&[at("上", 40.0, 1199.0, 600.0)], &[at("下", 38.0, 1201.0, 606.0)]), ["上"]);
        assert_eq!(split(&[at("上", 40.0, 1199.0, 600.0)], &[at("下", 40.0, 1201.0, 680.0)]), ["下"]);
        // 一边是整行，另一边只有一小截，或者断成了两截：留整行。整行没归到自己那块的也一样
        for whole in [1199.0, 1201.0] {
            assert_eq!(split(&[at("整行", 40.0, whole, 600.0)], &[at("一截", 40.0, 1201.0, 140.0)]), ["整行"]);
        }
        let halves = |a, b| [at("左半", 40.0, a, 280.0), at("右半", 340.0, b, 300.0)];
        for (a, b) in [(1201.0, 1201.0), (1199.0, 1201.0), (1199.0, 1199.0)] {
            assert_eq!(split(&[at("整行", 40.0, 1199.0, 600.0)], &halves(a, b)), ["整行"]);
            assert_eq!(split(&[at("整行", 40.0, 1201.0, 600.0)], &halves(a, b)), if a > 1200.0 { vec!["左半", "右半"] } else { vec!["整行"] });
        }
        // 两份各多出一截：都留着，不丢字
        assert_eq!(split(&[at("前", 40.0, 1199.0, 500.0)], &[at("后", 200.0, 1201.0, 500.0)]), ["前", "后"]);
    }

    #[test]
    fn a_line_cut_by_the_tile_edge_loses() {
        // 很高的字，上面那块只看到上半截，下面那块看到的是整行：中心在接缝哪一边都不留残的
        assert_eq!(split(&[("残", 40.0, 1195.0, 600.0, 250.0)], &[("整", 40.0, 1225.0, 600.0, 220.0)]), ["整"]);
        assert_eq!(split(&[("残", 40.0, 1216.0, 600.0, 208.0)], &[("整", 40.0, 1262.0, 600.0, 300.0)]), ["整"]);
        // 两边都只有半截、又都当成对方的：一截都不拿
        assert!(split(&[("残", 40.0, 1210.0, 600.0, 220.0)], &[("残", 40.0, 1190.0, 600.0, 220.0)]).is_empty());
        // 高一点、但完整的照样补、照样去重
        let tall = |text, middle| [(text, 40.0, middle, 600.0, 160.0)];
        assert_eq!(split(&tall("上", 1205.0), &tall("下", 1196.0)), ["上"]);
        assert_eq!(split(&tall("上", 1196.0), &tall("下", 1205.0)), ["上"]);
    }

    #[test]
    fn a_column_of_upright_text_keeps_both_ends() {
        // 竖着排的一列跨过接缝，两块各看到一头：都留着
        let part = |text, top: f64, bottom: f64| [(text, 40.0, (top + bottom) / 2.0, 28.0, bottom - top)];
        assert_eq!(split(&part("上头", 900.0, 1318.0), &part("下头", 1082.0, 1500.0)), ["上头", "下头"]);
        assert_eq!(split(&part("上头", 1000.0, 1230.0), &part("下头", 1110.0, 1300.0)), ["上头", "下头"]);
        // 下面那份只多出一点点，可两份各被切掉了一头，认出来的字对不上：也都留着
        assert_eq!(split(&part("上头", 900.0, 1320.0), &part("下头", 1080.0, 1332.0)), ["上头", "下头"]);
        // 两块都看全了的，只留一份
        assert_eq!(split(&part("一列", 1130.0, 1268.0), &part("一列'", 1132.0, 1270.0)), ["一列"]);
    }

    /// 一行行挨着排、上下内容一样（表格里的「0」「0」）：不管接缝压在哪、两块差几个像素，每行每列都正好一份
    #[test]
    fn dense_rows_are_never_merged() {
        let height = 20.0;
        for pitch in [11.0, 14.0, 20.0, 26.0] {
            for shift in 0..60 {
                for (up, low) in [(0.0, 0.0), (2.0, -2.0), (-2.0, 2.0), (2.5, 0.0), (0.0, 2.5)] {
                    let tile = |off: f64, from: f64, to: f64| -> Vec<Line> {
                        let rows = (0..40).map(|i| 1000.0 + f64::from(shift) * 0.5 + f64::from(i) * pitch);
                        rows.filter(|m| *m - height / 2.0 > from && *m + height / 2.0 < to)
                            .flat_map(|m| [("0", 40.0, m + off, 14.0, height), ("0", 90.0, m + off, 14.0, height)])
                            .collect()
                    };
                    let rows = 2 * (0..40).filter(|i| f64::from(*i) * pitch + 1000.0 + f64::from(shift) * 0.5 + height / 2.0 < 2400.0).count();
                    let out = split(&tile(up, 0.0, 1320.0), &tile(low, 1080.0, 2400.0));
                    assert_eq!(out.len(), rows, "行距 {pitch} 挪 {shift} 差 {up} {low}");
                }
            }
        }
    }

    #[test]
    fn superscripts_and_columns_are_not_copies() {
        // 上标、下标单独成一行，整个落在正文那一行的框里。接缝压在哪都各留一份
        for shift in (-40..40).map(|i| f64::from(i) * 0.5) {
            for (up, low) in [(1.0, -1.0), (-1.0, 1.0), (0.0, 0.0)] {
                let tile = |off: f64| {
                    let y = 1200.0 + shift + off;
                    [("²", 300.0, y - 11.0, 12.0, 16.0), ("正文", 40.0, y, 600.0, 40.0), ("₁", 400.0, y + 11.0, 12.0, 16.0)]
                };
                let mut out = split(&tile(up), &tile(low));
                out.sort_unstable();
                assert_eq!(out, ["²", "₁", "正文"], "{shift} {up} {low}");
            }
        }
        // 同一排的不同列
        let out = split(&[("甲", 40.0, 1199.0, 100.0, 36.0)], &[("乙", 150.0, 1201.0, 100.0, 36.0)]);
        assert_eq!(out, ["甲", "乙"]);
    }
}
