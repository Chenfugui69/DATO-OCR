//! 系统自带的文字识别（Vision 框架）。
//!
//! macOS 上这就是主力引擎：离线、零体积、中英文混排的准确率很高，不需要再带一个
//! RapidOCR。每个结果是一行文字和它的包围盒。

use std::cell::Cell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use image::RgbaImage;
use objc2::rc::{autoreleasepool, Retained};
use objc2::AnyThread;
use objc2_foundation::{NSArray, NSDictionary, NSRange, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRecognizedText, VNRequest,
    VNRequestTextRecognitionLevel,
};

use super::util;
use crate::error::{AppError, AppResult};
use crate::ocr::seam::{self, Span, Tile};
use crate::platform::{SysOcrLine, WordBox};

/// 识别语言，排前面的优先。简体中文的模型同时认英文和数字。
const LANGUAGES: [&str; 3] = ["zh-Hans", "zh-Hant", "en-US"];

pub fn available() -> bool {
    true
}

/// 又高又窄的图（长截图）要竖着切成几块分别认。Vision 对这种图很不可靠：实测 1601×13500 一行都不给、
/// 也不报错（长截图识字成了"没有识别出文字"），1601×6642 的一块里也会整段漏掉十几行；
/// 高不超过宽的两倍左右时稳定。只切高度超过 `TILE_FROM` 且高宽比超过 2 的图，普通截图不受影响
const TILE_FROM: u32 = 4096;
/// 每块至少这么高（很窄的长图按宽的两倍切会切得太碎）
const TILE_MIN: u32 = 2048;
/// 每块最多这么多像素（很宽的长图按宽的两倍切会太大）
const MAX_TILE_PIXELS: u64 = 8_000_000;
/// 相邻两块重叠的高度：一行字落在接缝上时，总有一块把它完整地包进去
const TILE_OVERLAP: u32 = 240;

/// 字太小（相对整张图）时，系统会大片整行不认，也不报错：整屏 2560×1440 的表格、日志少一半，1920×1080 的长文章几乎一行不给，
/// 调系统的最小字高没有用。行高的中位数不到图长边的这么多，就横竖都切开再认
const SMALL_TEXT: f64 = 0.011;
/// 只认出这么几行，说不准字有多小（整页漏掉时常常只剩一两行），也切开看看。字高过图长边的 `BIG_TEXT` 就不用：照片里的几个大字
const FEW_LINES: usize = 5;
const BIG_TEXT: f64 = 0.03;
/// 整张认出来的几行以外，像字的格子不到这么多，就算已经认全了，不用切：切了也多认不出来，还白等几秒
const MISSED: f64 = 0.005;
/// 每块长边多少。再小也不会更快：时间都花在一行行认字上
const TILE_SIDE: u32 = 1600;

/// 宽超过高的这么多倍、又矮于 `STRIP_MAX_HEIGHT` 才算扁条（小图进来之前已经放大过两倍）
const STRIP_ASPECT: u32 = 8;
const STRIP_MAX_HEIGHT: u32 = 260;

pub fn recognize(image: &RgbaImage) -> AppResult<Vec<SysOcrLine>> {
    // 换了新的一版、模型还没备好的话，先等它备好
    super::ocr_warm::ready();
    let (w, h) = image.dimensions();
    let tile = tile_height(w, h);
    let retries = Retries::new();
    if tile >= h {
        return recognize_one(image, &retries);
    }
    let mut tiles = Vec::new();
    let mut top = 0u32;
    loop {
        let bottom = (top + tile).min(h);
        let part = image::imageops::crop_imm(image, 0, top, w, bottom - top).to_image();
        let mut lines = recognize_one(&part, &retries)?;
        for line in &mut lines {
            move_line(line, 1.0, 0.0, f64::from(top));
        }
        tiles.push(Tile { top: f64::from(top), bottom: f64::from(bottom), lines });
        if bottom == h {
            break;
        }
        top = bottom - TILE_OVERLAP;
    }
    Ok(seam::share(tiles, span))
}

/// 重叠区里的行留哪一份，按外框算
fn span(line: &SysOcrLine) -> Span {
    Span {
        middle: line.y + line.height / 2.0,
        height: line.height,
        top: line.y,
        bottom: line.y + line.height,
        left: line.x,
        right: line.x + line.width,
    }
}

/// 每块多高：不用切时返回图高
fn tile_height(w: u32, h: u32) -> u32 {
    if w == 0 || h <= TILE_FROM || h <= w.saturating_mul(2) {
        return h;
    }
    let by_pixels = (MAX_TILE_PIXELS / u64::from(w)).min(u64::from(u32::MAX)) as u32;
    let rows = w.saturating_mul(2).max(TILE_MIN).min(by_pixels);
    // 宽到一块装不下几行的不切（切了也没用，还会切出一堆细条）
    if rows < TILE_OVERLAP * 4 {
        return h;
    }
    rows
}

/// 又宽又扁的一条（只框了聊天窗口的顶栏、一行表头）要在上下补一点空白再认。Vision 对这种图会漏认，
/// 或者只认出右上角的按钮：204 条顶栏里盖得住会话名的从 185 条变成 198 条。补得更多反而变差
fn strip_padding(w: u32, h: u32) -> u32 {
    if h == 0 || h >= STRIP_MAX_HEIGHT || w <= h.saturating_mul(STRIP_ASPECT) {
        return 0;
    }
    h / 2
}

/// 上下各接 `pad` 行底色。颜色取右上角里面一点的那个像素：左边常有字，最外一圈可能是窗口的描边
fn pad_strip(image: &RgbaImage, pad: u32) -> RgbaImage {
    let (w, h) = image.dimensions();
    let color = *image.get_pixel(w.saturating_sub(3), 2.min(h - 1));
    let mut out = RgbaImage::from_pixel(w, h + pad * 2, color);
    image::imageops::replace(&mut out, image, 0, i64::from(pad));
    out
}

/// 认出来的一行，和系统是不是把它当成了倒着的字
struct Seen {
    line: SysOcrLine,
    flipped: bool,
}

fn recognize_one(image: &RgbaImage, retries: &Retries) -> AppResult<Vec<SysOcrLine>> {
    let seen = recognize_padded(image)?;
    if needs_tiles(image.width().max(image.height()), &seen) && missed_some(image, &seen) {
        let few = seen.len() < FEW_LINES;
        let before = letters(seen.iter().map(|s| &s.line));
        let lines = recognize_tiles(image, retries)?;
        // 切开也会整列漏掉。整张认到过的补回来，不会比整张认的少
        let (mut lines, flipped) = fill_holes(lines, &seen);
        lines.extend(turn_upright(image, flipped, retries, recognize_padded));
        // 本来就只有几行字的，要明显多认出来才用：差一两个字多半是接缝上认错了
        if letters(&lines) >= if few { before + before / 10 + 3 } else { before } {
            return Ok(lines);
        }
    }
    Ok(turn_upright(image, seen, retries, recognize_padded))
}

/// 一共认出多少个字，空格不算
fn letters<'a>(lines: impl IntoIterator<Item = &'a SysOcrLine>) -> usize {
    lines.into_iter().map(|l| l.text.chars().filter(|c| !c.is_whitespace()).count()).sum()
}

/// 认出来的几行以外，还有没有像字的地方：分成比字略小的格子，里面有几排像素反复明暗变化的就像字。
/// 图标、照片也像，那就照样切开再认，只是慢一些；只有一根竖线的不像
fn missed_some(image: &RgbaImage, seen: &[Seen]) -> bool {
    let usual = usual_height(seen).unwrap_or(20.0);
    let (cw, ch) = ((usual * 1.1).round().clamp(16.0, 64.0) as usize, (usual * 0.5).round().max(6.0) as usize);
    let (w, h) = (image.width() as usize, image.height() as usize);
    let (cols, rows) = (w / cw, h / ch);
    let mut read = vec![false; cols * rows];
    for Seen { line, .. } in seen {
        let (cell_w, cell_h) = (cw as f64, ch as f64);
        let from = |at: f64, cell: f64| (at / cell - 0.5).max(0.0) as usize;
        let to = |end: f64, cell: f64, count: usize| ((end / cell).ceil().max(0.0) as usize).min(count);
        for row in from(line.y, cell_h)..to(line.y + line.height, cell_h, rows) {
            for col in from(line.x, cell_w)..to(line.x + line.width, cell_w, cols) {
                read[row * cols + col] = true;
            }
        }
    }
    let pixels = image.as_raw();
    let like_text = |row: usize, col: usize| {
        let busy = |y: usize| {
            let at = (y * w + col * cw) * 4;
            let luma = |p: &[u8]| (i32::from(p[0]) + 2 * i32::from(p[1]) + i32::from(p[2])) / 4;
            let line: Vec<i32> = pixels[at..at + cw * 4].chunks_exact(4).map(luma).collect();
            line.windows(2).filter(|p| (p[0] - p[1]).abs() >= 32).count() >= 4
        };
        (row * ch..(row + 1) * ch).filter(|&y| busy(y)).nth(1).is_some()
    };
    let (mut text, mut missed) = (0usize, 0usize);
    for row in 0..rows {
        for col in 0..cols {
            if like_text(row, col) {
                text += 1;
                missed += usize::from(!read[row * cols + col]);
            }
        }
    }
    missed as f64 > (text as f64 * MISSED).max(1.0)
}

/// 行高的中位数
fn usual_height(seen: &[Seen]) -> Option<f64> {
    let mut heights: Vec<f64> = seen.iter().map(|s| s.line.height).collect();
    heights.sort_by(f64::total_cmp);
    heights.get(heights.len() / 2).copied()
}

/// 切块漏认、整张认到过的补回来：整行都没有的补整行，只缺一截的补那一截。当成倒着的那些另外给出去，要裁出来重认
fn fill_holes(mut lines: Vec<SysOcrLine>, seen: &[Seen]) -> (Vec<SysOcrLine>, Vec<Seen>) {
    let known = lines.len();
    let mut again = Vec::new();
    for Seen { line, flipped } in seen {
        let row: Vec<(f64, f64)> = lines[..known].iter().filter(|o| same_row(o, line)).map(|o| (o.x, o.x + o.width)).collect();
        // 多少宽度已经有了
        let had = |from: f64, to: f64| row.iter().map(|r| (r.1.min(to) - r.0.max(from)).max(0.0)).sum::<f64>();
        if *flipped {
            if had(line.x, line.x + line.width) < line.width * 0.3 {
                again.push(Seen { line: line.clone(), flipped: true });
            }
            continue;
        }
        let edges = unit_edges(line);
        let units: Vec<u16> = line.text.encode_utf16().collect();
        let blank = |i: usize| units[i] == u16::from(b' ');
        // 一段连着的字母、数字是一个整体，别的一个字一个字看
        let whole = |i: usize| line.words.iter().find(|w| i >= w.start && i < w.start + w.len).map_or((i, i + 1), |w| (w.start, w.start + w.len));
        let missing = |i: usize| {
            let (from, to) = whole(i);
            had(edges[from], edges[to]) < (edges[to] - edges[from]) * 0.5
        };
        let mut i = 0;
        while i < units.len() {
            if blank(i) || !missing(i) {
                i += 1;
                continue;
            }
            let from = i;
            let mut to = i;
            while i < units.len() && (blank(i) || missing(i)) {
                i += 1;
                if !blank(i - 1) {
                    to = i;
                }
            }
            // 单独一个标点、量偏了的半个字不算
            let word = line.words.iter().any(|w| w.start >= from && w.start < to);
            if word || row.is_empty() || edges[to] - edges[from] > line.height * 1.5 {
                let piece = slice(line, from, to, &edges);
                // 切块只认到号码的后几位时，补的是整个号码：那几位不留两份
                for other in lines[..known].iter_mut().filter(|o| same_row(o, &piece)) {
                    give_way(other, piece.x, piece.x + piece.width);
                }
                lines.push(piece);
            }
        }
    }
    lines.retain(|l| !l.text.is_empty());
    (lines, again)
}

/// 去掉 `line` 开头、末尾落在 `from` 到 `to` 里的字，全在里面就清空
fn give_way(line: &mut SysOcrLine, from: f64, to: f64) {
    let edges = unit_edges(line);
    let count = edges.len() - 1;
    let within = |i: &usize| {
        let middle = (edges[*i] + edges[*i + 1]) / 2.0;
        middle > from && middle < to
    };
    let first = (0..count).take_while(within).count();
    let last = count - (first..count).rev().take_while(within).count();
    if first > 0 || last < count {
        *line = slice(line, first, last, &edges);
    }
}

/// 字相对整张图太小，要切成小块再认
fn needs_tiles(long_side: u32, seen: &[Seen]) -> bool {
    if long_side <= TILE_SIDE {
        return false;
    }
    let Some(usual) = usual_height(seen) else { return true };
    let limit = if seen.len() < FEW_LINES { BIG_TEXT } else { SMALL_TEXT };
    usual < f64::from(long_side) * limit
}

/// 横竖都切开，一块一块认，再拼回整张图的位置。左右被切断的行先接起来，上下重叠的地方再按整行留一份
fn recognize_tiles(image: &RgbaImage, retries: &Retries) -> AppResult<Vec<SysOcrLine>> {
    let (w, h) = image.dimensions();
    let half = f64::from(TILE_OVERLAP / 2);
    let mut tiles = Vec::new();
    for (top, height) in cuts(h) {
        let mut row: Vec<SysOcrLine> = Vec::new();
        for (left, width) in cuts(w) {
            let part = image::imageops::crop_imm(image, left, top, width, height).to_image();
            let mut lines = turn_upright(&part, recognize_padded(&part)?, retries, recognize_padded);
            for line in &mut lines {
                move_line(line, 1.0, f64::from(left), f64::from(top));
            }
            row = if left == 0 { lines } else { stitch(row, lines, f64::from(left) + half) };
        }
        tiles.push(Tile { top: f64::from(top), bottom: f64::from(top + height), lines: row });
    }
    Ok(seam::share(tiles, span))
}

/// 把 `len` 切成一样长的几段，相邻两段重叠至少 `TILE_OVERLAP`：(起点, 长度)
fn cuts(len: u32) -> Vec<(u32, u32)> {
    if len <= TILE_SIDE {
        return vec![(0, len)];
    }
    let step = TILE_SIDE - TILE_OVERLAP;
    let count = (len - TILE_OVERLAP).div_ceil(step);
    let size = (len + (count - 1) * TILE_OVERLAP).div_ceil(count);
    (0..count).map(|i| i * (size - TILE_OVERLAP)).map(|from| (from, size.min(len - from))).collect()
}

/// 左右两块认出来的行合到一起，`seam` 是重叠区正中间。跨过它的一行两边各认到大半，各取一截接成一行
fn stitch(left: Vec<SysOcrLine>, right: Vec<SysOcrLine>, seam: f64) -> Vec<SysOcrLine> {
    // 两边量的位置差几个像素，刚好碰着的不算跨过；差不多就在正中间的两边都留着，后面去重
    let slack = |l: &SysOcrLine| l.height / 2.0;
    let center = |l: &SysOcrLine| l.x + l.width / 2.0;
    let crosses = |l: &SysOcrLine| l.x < seam - slack(l) && l.x + l.width > seam + slack(l);
    let shared = |a: &SysOcrLine, b: &SysOcrLine| (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let half = |a: &SysOcrLine, b: &SysOcrLine| shared(a, b) > a.width.min(b.width) * 0.5;
    let mut out: Vec<SysOcrLine> = Vec::with_capacity(left.len() + right.len());
    let mut rest: Vec<Option<SysOcrLine>> = right.into_iter().map(Some).collect();
    for line in left {
        if !crosses(&line) {
            if center(&line) < seam + slack(&line) {
                out.push(line);
            }
            continue;
        }
        // 从接缝边上开始、到接缝边上为止的，那边量出来可能不算跨过，重叠过半就是同一行
        let other = rest.iter_mut().filter(|o| o.as_ref().is_some_and(|o| same_row(&line, o) && (crosses(o) || half(&line, o)))).max_by(|a, b| {
            let width = |o: &Option<SysOcrLine>| o.as_ref().map_or(0.0, |o| o.width);
            width(a).total_cmp(&width(b))
        });
        match other.and_then(Option::take) {
            Some(other) => out.push(one_line(line, other, seam)),
            None => out.push(line),
        }
    }
    let known = out.len();
    for line in rest.into_iter().flatten() {
        // 左边那块已经认到了的不要再来一份
        let taken = out[..known].iter().any(|o| same_row(o, &line) && half(o, &line));
        if !taken && (crosses(&line) || center(&line) >= seam - slack(&line)) {
            out.push(line);
        }
    }
    out
}

fn same_row(a: &SysOcrLine, b: &SysOcrLine) -> bool {
    let shared = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    shared > a.height.min(b.height) * 0.5
}

/// 两块认到的同一行合成一行。有一块看到了整行（另一块被边切掉了一头），就用那一份；都只看到一截的才接起来
fn one_line(left: SysOcrLine, right: SysOcrLine, seam: f64) -> SysOcrLine {
    let slack = left.height.min(right.height) / 2.0;
    let reach = f64::from(TILE_OVERLAP / 2);
    let (left_end, right_end) = (left.x + left.width, right.x + right.width);
    let left_cut = left_end > seam + reach - slack;
    let right_cut = right.x < seam - reach + slack;
    if left_end >= right_end - slack && !left_cut {
        return left;
    }
    if right.x <= left.x + slack && !right_cut {
        return right;
    }
    join_at(left, right, seam)
}

/// 同一行字，左边那块认的取前半截，右边那块认的取后半截。先找两边都认出来的几个字，从那里接；
/// 找不到再断在离 `seam` 最近的两个词之间，不把号码从中间切开
fn join_at(left: SysOcrLine, right: SysOcrLine, seam: f64) -> SysOcrLine {
    let (edges, theirs) = (unit_edges(&left), unit_edges(&right));
    let inside_word = |i: usize| left.words.iter().any(|w| i > w.start && i < w.start + w.len);
    // 离两块的边至少还有一小截，那里的字是完整的
    let near = f64::from(TILE_OVERLAP) * 0.4;
    let nearest = |whole: bool| {
        (0..edges.len())
            .filter(|&i| (edges[i] - seam).abs() <= near && !(whole && inside_word(i)))
            .min_by(|&a, &b| (edges[a] - seam).abs().total_cmp(&(edges[b] - seam).abs()))
    };
    let by_position = || {
        let at = nearest(true).or_else(|| nearest(false))?;
        let from = theirs.windows(2).position(|e| (e[0] + e[1]) / 2.0 >= edges[at]).unwrap_or(theirs.len() - 1);
        Some((at, from))
    };
    let Some((at, from)) = same_letters(&left, &right, seam, near).or_else(by_position) else { return left };
    // 接口上的空格单独算：挨得近的两列，系统给的两段框会叠在一起，空格一点宽度都没有，两边都可能没带上它
    let (mine, other): (Vec<u16>, Vec<u16>) = (left.text.encode_utf16().collect(), right.text.encode_utf16().collect());
    let blank = |u: &u16| *u == u16::from(b' ');
    let head_end = mine[..at].iter().rposition(|u| !blank(u)).map_or(0, |i| i + 1);
    let tail_start = from + other[from..].iter().take_while(|u| blank(u)).count();
    let spaced = head_end < at || tail_start > from || mine.get(at).is_some_and(blank) || (from > 0 && blank(&other[from - 1]));
    let mut joined = slice(&left, 0, head_end, &edges);
    let tail = slice(&right, tail_start, theirs.len() - 1, &theirs);
    if spaced && head_end > 0 && !tail.text.is_empty() {
        joined.text.push(' ');
    }
    let head = joined.text.encode_utf16().count();
    let (top, bottom) = (joined.y.min(tail.y), (joined.y + joined.height).max(tail.y + tail.height));
    joined.width = (tail.x + tail.width).max(joined.x + joined.width) - joined.x;
    (joined.y, joined.height) = (top, bottom - top);
    joined.confidence = joined.confidence.min(tail.confidence);
    joined.text.push_str(&tail.text);
    joined.words.extend(tail.words.into_iter().map(|w| WordBox { start: w.start + head, ..w }));
    joined
}

/// 重叠区里两边都认出来的几个字：左边从第几个码元起、右边从第几个码元起是同一个字，从这里换成右边的。
/// 汉字的位置是按字宽估的，差半个字就会重一个、丢一个，所以要看字：前后几个都一样、位置也差不多。
/// 同样的字挨着好几个（00000）时，位置最接近的那一对才对
fn same_letters(left: &SysOcrLine, right: &SysOcrLine, seam: f64, near: f64) -> Option<(usize, usize)> {
    let letters = |line: &SysOcrLine| -> Vec<(usize, f64, u16)> {
        let edges = unit_edges(line);
        line.text.encode_utf16().enumerate().filter(|(_, u)| *u != u16::from(b' ')).map(|(i, u)| (i, edges[i], u)).collect()
    };
    let (mine, theirs) = (letters(left), letters(right));
    let inside_word = |i: usize| left.words.iter().any(|w| i > w.start && i < w.start + w.len);
    let mut best: Option<(f64, usize, usize)> = None;
    for (a, &(i, x, _)) in mine.iter().enumerate().filter(|(_, l)| (l.1 - seam).abs() <= near) {
        for (b, &(j, other_x, _)) in theirs.iter().enumerate().filter(|(_, l)| (l.1 - x).abs() <= left.height * 1.2) {
            let before = mine[..a].iter().rev().zip(theirs[..b].iter().rev()).take(2).take_while(|(p, q)| p.2 == q.2).count();
            let after = mine[a..].iter().zip(&theirs[b..]).take(2).take_while(|(p, q)| p.2 == q.2).count();
            // 右边那块就是从这个字开始的，前面没有字可比
            if after == 0 || (before == 0 && b > 0) || (b == 0 && after < 2) {
                continue;
            }
            // 前后一样的字越多越可靠；不从号码中间接
            let doubt = (4 - before - after) as f64 * left.height * 4.0 + if inside_word(i) { f64::from(TILE_OVERLAP) } else { 0.0 };
            let score = (x - seam).abs() + (other_x - x).abs() * 3.0 + doubt;
            if best.is_none_or(|b| score < b.0) {
                best = Some((score, i, j));
            }
        }
    }
    best.map(|(_, i, j)| (i, j))
}

/// 第 `from` 到第 `to` 个 UTF-16 码元那一截。表情占两个码元，断在它中间的往后挪一个：整个归前面那一截
fn slice(line: &SysOcrLine, from: usize, to: usize, edges: &[f64]) -> SysOcrLine {
    let units: Vec<u16> = line.text.encode_utf16().collect();
    let whole = |i: usize| i + usize::from(units.get(i).is_some_and(|u| (0xDC00..0xE000).contains(u)));
    let (from, to) = (whole(from), whole(to));
    let words = line.words.iter().filter_map(|w| {
        let (start, end) = (w.start.max(from), (w.start + w.len).min(to));
        (end > start).then(|| WordBox { start: start - from, len: end - start, x: edges[start], width: edges[end] - edges[start], ..*w })
    });
    SysOcrLine {
        text: String::from_utf16_lossy(&units[from..to]),
        x: edges[from],
        width: edges[to] - edges[from],
        words: words.collect(),
        ..line.clone()
    }
}

/// 每个 UTF-16 码元的左边在哪，最后再加上右端。字母、数字有系统给的位置；中间的汉字一样宽，标点窄一些，按比例分
fn unit_edges(line: &SysOcrLine) -> Vec<f64> {
    let mut weights = Vec::new();
    for c in line.text.chars() {
        let weight = if c == ' ' { 0.3 } else if c.is_ascii_alphanumeric() { 0.56 } else if c.is_ascii() { 0.4 } else { 1.0 };
        weights.push(weight);
        weights.extend((1..c.len_utf16()).map(|_| 0.0));
    }
    let mut fixed = vec![(0, line.x)];
    for w in &line.words {
        fixed.push((w.start, w.x));
        fixed.push((w.start + w.len, w.x + w.width));
    }
    fixed.push((weights.len(), line.x + line.width));
    let mut edges = vec![line.x; weights.len() + 1];
    for pair in fixed.windows(2) {
        let ((a, xa), (b, xb)) = (pair[0], pair[1]);
        let total: f64 = weights[a..b.max(a)].iter().sum();
        let mut x = xa;
        for i in a..b {
            edges[i] = x;
            x += (xb - xa).max(0.0) * weights[i] / total.max(0.001);
        }
        edges[b] = xb.max(xa);
    }
    edges
}

fn recognize_padded(image: &RgbaImage) -> AppResult<Vec<Seen>> {
    let pad = strip_padding(image.width(), image.height());
    if pad == 0 {
        return recognize_plain(image);
    }
    let mut seen = recognize_plain(&pad_strip(image, pad))?;
    for Seen { line, .. } in &mut seen {
        move_line(line, 1.0, 0.0, -f64::from(pad));
    }
    Ok(seen)
}

/// 坐标先除以 `scale`，再挪 (dx, dy)
fn move_line(line: &mut SysOcrLine, scale: f64, dx: f64, dy: f64) {
    line.x = line.x / scale + dx;
    line.y = line.y / scale + dy;
    line.width /= scale;
    line.height /= scale;
    for word in &mut line.words {
        word.x = word.x / scale + dx;
        word.y = word.y / scale + dy;
        word.width /= scale;
        word.height /= scale;
    }
}

/// 倒着认的行一次识字最多重认这么多，切成几块都算在一起，一行二十来毫秒。正着的表格整页被当成倒的时，有上百行都要重认；
/// 图真是倒着的，头几行就停了
const MAX_RETRIES: usize = 400;
/// 重认总共最多花这么久。机器忙的时候一行要一百多毫秒，几百行会等上一分钟
const RETRY_TIME: Duration = Duration::from_secs(8);
/// 试过这么多行，正着的还不占多数，就不用再试了
const GIVE_UP_AFTER: usize = 3;
/// 矮于这么多像素的行放大两倍再认
const SMALL_LINE: f64 = 60.0;

/// 一次识字里还能重认几行。从头一行开始算时间，到点就用手上的结果
struct Retries {
    left: Cell<usize>,
    until: Cell<Option<Instant>>,
}

impl Retries {
    fn new() -> Self {
        Self { left: Cell::new(MAX_RETRIES), until: Cell::new(None) }
    }

    /// 还能再认一行就记上一行
    fn take(&self) -> bool {
        let until = self.until.get().unwrap_or_else(|| Instant::now() + RETRY_TIME);
        self.until.set(Some(until));
        let ok = self.left.get() > 0 && Instant::now() < until;
        self.left.set(self.left.get().saturating_sub(1));
        ok
    }
}

/// 单独一行的号码、表格里的一列日期，系统有时当成倒着的字：「138 0013 8000」认成「0008 CLOO 8CL」，
/// 号码就打不上码，复制出来也是乱的。实测 1.7 万行里有 119 行，单独裁出来再认全都正过来了。
/// 没认出来的原样留着。
///
/// 图真是倒着的（拍反了的照片）时一行都不能换：「8088」「pod」这样的裁出来，正着倒着都读得通，会换成转过来的样子。
/// 单看一行分不出来，看多数：一开始就正着的加上正过来的，要比还是倒着的多。
/// 不能只看「是不是每一行都倒着」：小表格正着也会整张被当成倒的（29 行、30 行的都见过）
fn turn_upright(
    image: &RgbaImage,
    seen: Vec<Seen>,
    retries: &Retries,
    read: impl Fn(&RgbaImage) -> AppResult<Vec<Seen>>,
) -> Vec<SysOcrLine> {
    let mut upright = seen.iter().filter(|s| !s.flipped).count();
    let mut still_flipped = 0;
    let mut better: HashMap<usize, Vec<SysOcrLine>> = HashMap::new();
    let suspects = seen.iter().enumerate().filter(|(_, s)| s.flipped);
    for (tried, (i, Seen { line, .. })) in suspects.enumerate() {
        if (tried >= GIVE_UP_AFTER && still_flipped >= upright) || !retries.take() {
            break;
        }
        match read_again(image, line, &read) {
            Again::Upright(lines) => {
                upright += 1;
                better.insert(i, lines);
            }
            Again::Flipped => still_flipped += 1,
            Again::Unclear => {}
        }
    }
    if still_flipped >= upright {
        better.clear();
    }
    seen.into_iter()
        .enumerate()
        .flat_map(|(i, s)| better.remove(&i).unwrap_or_else(|| vec![s.line]))
        .collect()
}

/// 裁出来再认一遍的结果
enum Again {
    /// 正过来了，位置已经换算回整张图里的
    Upright(Vec<SysOcrLine>),
    Flipped,
    /// 没认出来，或者只认出一小截
    Unclear,
}

/// 把一行连着一点点边裁出来再认一遍
fn read_again(
    image: &RgbaImage,
    line: &SysOcrLine,
    read: impl Fn(&RgbaImage) -> AppResult<Vec<Seen>>,
) -> Again {
    // 边留得多了会带进旁边一列、上下两行的字
    let (dx, dy) = (line.height * 0.3, line.height * 0.2);
    let left = (line.x - dx).max(0.0).floor() as u32;
    let top = (line.y - dy).max(0.0).floor() as u32;
    let right = ((line.x + line.width + dx).ceil() as u32).min(image.width());
    let bottom = ((line.y + line.height + dy).ceil() as u32).min(image.height());
    if right <= left || bottom <= top {
        return Again::Unclear;
    }
    let mut part = image::imageops::crop_imm(image, left, top, right - left, bottom - top).to_image();
    let scale = if line.height < SMALL_LINE { 2 } else { 1 };
    if scale > 1 {
        part = image::imageops::resize(
            &part,
            part.width() * scale,
            part.height() * scale,
            image::imageops::FilterType::CatmullRom,
        );
    }
    let Ok(seen) = read(&part) else { return Again::Unclear };
    let mut lines = Vec::new();
    for Seen { line: mut found, flipped } in seen {
        if flipped {
            return Again::Flipped;
        }
        move_line(&mut found, f64::from(scale), f64::from(left), f64::from(top));
        // 上下两行露进来的一条边不要
        let center = found.y + found.height / 2.0;
        if center >= line.y && center < line.y + line.height {
            lines.push(found);
        }
    }
    // 只认出一小截的不换：原来那一行至少框得住整段
    let width: f64 = lines.iter().map(|l| l.width).sum();
    if width >= line.width * 0.6 {
        Again::Upright(lines)
    } else {
        Again::Unclear
    }
}

/// 每一段连续的字母、数字在 `text` 里的范围（UTF-16 码元）。汉字不用：打码按整行外框盖得住
fn word_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    let mut open = false;
    for c in text.chars() {
        let word = c.is_ascii_alphanumeric();
        if word && open {
            if let Some(last) = out.last_mut() {
                last.1 += 1;
            }
        } else if word {
            out.push((at, 1));
        }
        open = word;
        at += c.len_utf16();
    }
    out
}

/// 问系统每段字母、数字的真实位置。中英混排的一行按字宽估，号码最后一位会露出半截
fn word_boxes(best: &VNRecognizedText, text: &str, w: f64, h: f64) -> Vec<WordBox> {
    word_ranges(text)
        .into_iter()
        .filter_map(|(start, len)| {
            // SAFETY: 范围是按同一个字符串的 UTF-16 长度算的，不会越界。
            let found = unsafe { best.boundingBoxForRange_error(NSRange::new(start, len)) }.ok()?;
            let b = unsafe { found.boundingBox() };
            Some(WordBox {
                start,
                len,
                x: b.origin.x * w,
                y: (1.0 - b.origin.y - b.size.height) * h,
                width: b.size.width * w,
                height: b.size.height * h,
            })
        })
        .collect()
}

/// 左上角跑到了右上角的右边：系统以为这行字是倒着的。竖着的字左右两角差不多在一条竖线上，不算
fn upside_down(top_left: (f64, f64), top_right: (f64, f64)) -> bool {
    let (dx, dy) = (top_left.0 - top_right.0, top_left.1 - top_right.1);
    dx > 0.0 && dx > dy.abs()
}

/// 认一遍。报错多半是编好的模型被系统清掉了：重备好再认一遍，救不回来才报错
fn recognize_plain(image: &RgbaImage) -> AppResult<Vec<Seen>> {
    read(image).or_else(|err| if super::ocr_warm::revive() { read(image) } else { Err(err) })
}

/// 认不认得出字来。只认一遍，报错也不去重备：重备的时候就靠它试（`ocr_warm.rs`）
pub(super) fn reads(image: &RgbaImage) -> bool {
    read(image).is_ok_and(|seen| !seen.is_empty())
}

fn read(image: &RgbaImage) -> AppResult<Vec<Seen>> {
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let cg = util::cgimage_from_rgba(image, true).ok_or_else(|| AppError::msg("图片转换失败"))?;
    autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(true);
        let languages: Vec<Retained<NSString>> =
            LANGUAGES.iter().map(|l| NSString::from_str(l)).collect();
        request.setRecognitionLanguages(&NSArray::from_retained_slice(&languages));

        // SAFETY: cg 是有效的 CGImage，处理器创建时会持有它。
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &*cg.0.cast_const().cast(),
                &NSDictionary::new(),
            )
        };
        let requests: Retained<NSArray<VNRequest>> =
            NSArray::from_slice(&[&**request as &VNRequest]);
        handler
            .performRequests_error(&requests)
            // 重备也救不回来的，只有重启能好（见 `ocr_warm.rs`）；图本身的毛病只有「不到三个像素宽」一种
            .map_err(|err| AppError::msg(format!("识别失败，重启 DATO OCR 再试：{}", err.localizedDescription())))?;

        let mut lines = Vec::new();
        for observation in request.results().iter().flat_map(|r| r.iter()) {
            let Some(best) = observation.topCandidates(1).firstObject() else {
                continue;
            };
            let text = best.string().to_string();
            if text.trim().is_empty() {
                continue;
            }
            // 包围盒是 0–1 的比例坐标，原点在左下角
            let b = unsafe { observation.boundingBox() };
            let (tl, tr) = unsafe { (observation.topLeft(), observation.topRight()) };
            let words = word_boxes(&best, &text, w, h);
            lines.push(Seen {
                flipped: upside_down((tl.x * w, tl.y * h), (tr.x * w, tr.y * h)),
                line: SysOcrLine {
                    text,
                    x: b.origin.x * w,
                    y: (1.0 - b.origin.y - b.size.height) * h,
                    width: b.size.width * w,
                    height: b.size.height * h,
                    confidence: best.confidence(),
                    words,
                },
            });
        }
        Ok(lines)
    })
}

#[cfg(test)]
mod tests {
    use image::{Rgba, RgbaImage};

    use super::Seen;
    use crate::platform::{SysOcrLine, WordBox};

    #[test]
    fn flat_strips_get_blank_rows() {
        // 放大两倍以后的顶栏：上下各补半个高度
        assert_eq!(super::strip_padding(1436, 116), 58);
        assert_eq!(super::strip_padding(2872, 232), 116);
        // 不够扁的、够高的、空的不动
        assert_eq!(super::strip_padding(900, 116), 0);
        assert_eq!(super::strip_padding(3840, 400), 0);
        assert_eq!(super::strip_padding(100, 0), 0);

        let bg = Rgba([247, 247, 247, 255]);
        let mut strip = RgbaImage::from_pixel(90, 10, bg);
        strip.put_pixel(4, 5, Rgba([0, 0, 0, 255]));
        let padded = super::pad_strip(&strip, 5);
        assert_eq!(padded.dimensions(), (90, 20));
        assert_eq!((*padded.get_pixel(0, 0), *padded.get_pixel(89, 19)), (bg, bg));
        // 原来的内容只往下挪了补的那么多：识完减回去正好
        assert_eq!(padded.get_pixel(4, 10).0, [0, 0, 0, 255]);
    }

    fn line(text: &str, x: f64, y: f64, width: f64, height: f64) -> SysOcrLine {
        let word = WordBox { start: 0, len: 3, x, y, width: 30.0, height };
        SysOcrLine { text: text.into(), x, y, width, height, confidence: 0.5, words: vec![word] }
    }

    #[test]
    fn upside_down_lines_are_read_again() {
        // 坐标原点在左下角。正着、倒着、竖着（从上往下、从下往上）
        assert!(!super::upside_down((10.0, 50.0), (90.0, 50.0)));
        assert!(super::upside_down((90.0, 20.0), (10.0, 20.0)));
        assert!(!super::upside_down((30.0, 90.0), (31.0, 10.0)));
        assert!(!super::upside_down((31.0, 10.0), (30.0, 90.0)));

        let image = RgbaImage::new(400, 200);
        let seen = |text, flipped| Seen { line: line(text, 100.0, 50.0, 200.0, 20.0), flipped };
        let texts = |lines: &[SysOcrLine]| lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>();
        // 裁出来的是 (94,46) 起的 212×28，放大了两倍；上一行露进来的一条边不要
        let read = |part: &RgbaImage| {
            assert_eq!(part.dimensions(), (424, 56));
            Ok(vec![
                Seen { line: line("上一行", 12.0, 0.0, 300.0, 6.0), flipped: false },
                Seen { line: line("138 0013 8000", 14.0, 10.0, 396.0, 36.0), flipped: false },
            ])
        };
        let out = super::turn_upright(&image, vec![seen("正常", false), seen("0008 CLOO 8CL", true)], &super::Retries::new(), read);
        assert_eq!(texts(&out), ["正常", "138 0013 8000"]);
        assert_eq!((out[1].x, out[1].y, out[1].width, out[1].height), (101.0, 51.0, 198.0, 18.0));
        assert_eq!((out[1].words[0].x, out[1].words[0].width), (101.0, 15.0));

        // 再认还是倒的、什么都没认出、只认出一小截：都留原来的
        for found in [vec![seen("甲", true)], vec![], vec![Seen { line: line("8", 14.0, 10.0, 40.0, 36.0), flipped: false }]] {
            let found = std::cell::RefCell::new(Some(found));
            let out = super::turn_upright(&image, vec![seen("原来的", true)], &super::Retries::new(), |_| Ok(found.take().unwrap()));
            assert_eq!(texts(&out), ["原来的"]);
        }
    }

    /// 图真是倒着的，有几行裁出来却「正过来」了（正着倒着都读得通）：看多数，一行都不换。
    /// 反过来，正着的小表格整张被当成倒的，绝大多数都正得过来，就照换
    #[test]
    fn a_few_ambiguous_lines_do_not_decide_for_the_whole_picture() {
        let image = RgbaImage::new(400, 10000);
        // `turns`：第几行裁出来是正的；`upright`：另有几行一开始就是正的
        let run = |total: u32, turns: &[u32], upright: u32| {
            let line_at = |i: u32, text: &str| line(text, 100.0, f64::from(i) * 60.0 + 50.0, 200.0, 20.0);
            let mut seen: Vec<Seen> =
                (0..total).map(|i| Seen { line: line_at(i, "8088"), flipped: true }).collect();
            seen.extend((total..total + upright).map(|i| Seen { line: line_at(i, "正常"), flipped: false }));
            let at = std::cell::Cell::new(0);
            let out = super::turn_upright(&image, seen, &super::Retries::new(), |_| {
                let i = at.replace(at.get() + 1);
                let flipped = !turns.contains(&i);
                Ok(vec![Seen { line: line("8808", 14.0, 10.0, 396.0, 36.0), flipped }])
            });
            assert_eq!(out.len() as u32, total + upright);
            (out.iter().filter(|l| l.text == "8808").count(), at.get())
        };
        // 倒着的编号表：前三行里有一行、最后才有一行、一半一半
        assert_eq!(run(12, &[1], 0), (0, super::GIVE_UP_AFTER as u32));
        assert_eq!(run(2, &[1], 0).0, 0);
        assert_eq!(run(4, &[0, 1], 0).0, 0);
        // 正着的表：整张都被当成倒的，只有一行没正过来；大半本来就是正着的，头三行都没正过来
        assert_eq!(run(30, &(1..30).collect::<Vec<_>>(), 0), (29, 30));
        assert_eq!(run(6, &[3, 4, 5], 20), (3, 6));
        // 一整页数字表格都被当成倒的：每一行都要重认，不能认了上半页就停
        assert_eq!(run(150, &(0..150).collect::<Vec<_>>(), 0), (150, 150));
    }

    #[test]
    fn pictures_that_really_are_upside_down_are_left_alone() {
        let image = RgbaImage::new(400, 4000);
        let tried = std::cell::Cell::new(0);
        let lines = (0..50).map(|i| Seen { line: line("倒", 100.0, f64::from(i) * 60.0, 200.0, 20.0), flipped: true });
        let out = super::turn_upright(&image, lines.collect(), &super::Retries::new(), |_| {
            tried.set(tried.get() + 1);
            Ok(vec![Seen { line: line("倒", 0.0, 10.0, 400.0, 40.0), flipped: true }])
        });
        assert_eq!((out.len(), tried.get()), (50, super::GIVE_UP_AFTER));
    }

    #[test]
    fn small_text_on_big_screens_is_read_in_tiles() {
        let page = |rows: u32, height: f64| -> Vec<Seen> {
            (0..rows).map(|i| Seen { line: line("一行字", 10.0, f64::from(i) * 40.0, 300.0, height), flipped: false }).collect()
        };
        // 整屏 1920×1080、5120×2880 的小字；整页只认出一两行的；一行都没有的
        assert!(super::needs_tiles(1920, &page(50, 16.0)));
        assert!(super::needs_tiles(5120, &page(100, 37.0)));
        assert!(super::needs_tiles(1920, &page(2, 27.0)));
        assert!(super::needs_tiles(1920, &[]));
        // 字够大的窗口、小图、只有几个大字的照片，整张认就好
        assert!(!super::needs_tiles(2120, &page(40, 30.0)));
        assert!(!super::needs_tiles(super::TILE_SIDE, &page(50, 12.0)));
        assert!(!super::needs_tiles(4032, &page(3, 200.0)));

        for len in [900, 1600, 1601, 1920, 2560, 2880, 5120, 7680] {
            let parts = super::cuts(len);
            assert_eq!((parts[0].0, parts[parts.len() - 1].0 + parts[parts.len() - 1].1), (0, len));
            assert!(parts.iter().all(|p| p.1 <= super::TILE_SIDE));
            assert!(parts.windows(2).all(|p| p[0].0 + p[0].1 >= p[1].0 + super::TILE_OVERLAP), "{len}: {parts:?}");
        }
    }

    /// 一行等宽的字：汉字 20 宽，数字、空格 10 宽。字母、数字按段带位置，和系统给的一样
    fn typed(text: &str, x: f64, y: f64) -> SysOcrLine {
        let (mut at, mut left, mut edges) = (0, x, Vec::new());
        for c in text.chars() {
            edges.push(left);
            left += if c.is_ascii() { 10.0 } else { 20.0 };
            edges.extend((1..c.len_utf16()).map(|_| left));
            at += c.len_utf16();
        }
        edges.push(left);
        assert_eq!(edges.len(), at + 1);
        let words = super::word_ranges(text).into_iter().map(|(start, len)| WordBox { start, len, x: edges[start], y, width: edges[start + len] - edges[start], height: 20.0 });
        SysOcrLine { text: text.into(), x, y, width: left - x, height: 20.0, confidence: 0.5, words: words.collect() }
    }

    /// 横着切成两块时，被切断的一行要接回一行：不多字、不少字，号码不从中间断开，没被切断的不重复
    #[test]
    fn lines_cut_by_a_tile_edge_are_joined() {
        let text = "今天下午三点开会，打 13800138000 或者发到 lily@example.com，记得带上材料🍊谢谢";
        let whole = typed(text, 0.0, 100.0);
        let cut = |from: f64, to: f64| {
            // 边上切到一半的字认成了别的
            let edges = super::unit_edges(&whole);
            let first = edges.iter().position(|&e| e >= from).unwrap();
            let last = edges.iter().rposition(|&e| e <= to).unwrap();
            let mut part = super::slice(&whole, first, last, &edges);
            if from > 0.0 { part = typed(&format!("卜{}", part.text), edges[first] - 20.0, 100.0); }
            if to < whole.width { part = typed(&format!("{}丨", part.text), part.x, 100.0); }
            part
        };
        for seam in (0..100).map(|i| 250.0 + f64::from(i) * 5.0) {
            let left = vec![cut(0.0, seam + 120.0), typed("只在左边", 40.0, 200.0), typed("重叠区里", seam - 100.0, 240.0)];
            let right = vec![cut(seam - 120.0, 5000.0), typed("重叠区里", seam - 100.0, 240.0), typed("只在右边", seam + 60.0, 300.0)];
            let out = super::stitch(left, right, seam);
            let texts: Vec<_> = out.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts, [text, "只在左边", "重叠区里", "只在右边"], "{seam}");
            // 汉字的位置是按比例分的，差几个像素
            assert!(out[0].x == 0.0 && (out[0].width - whole.width).abs() < 5.0, "{seam}: {}", out[0].width);
            // 号码还是完整的一段，位置对得上原来的字
            let phone = |l: &SysOcrLine| *l.words.iter().find(|w| w.len == 11).unwrap();
            let (got, want) = (phone(&out[0]), phone(&whole));
            assert!(got.start == want.start && (got.x - want.x).abs() < 5.0 && (got.width - want.width).abs() < 1.0, "{seam}: {got:?}");
        }
        // 刚好碰到接缝、正中间压着接缝的，两边量的位置差一两个像素：留一份，不丢也不重复
        for (a, b) in [(-1.0, 1.0), (1.0, -1.0), (0.0, 0.0)] {
            for (text, x) in [("刚好碰到", 420.0), ("8", 495.0), ("一二", 480.0), ("从这开始", 499.0)] {
                let out = super::stitch(vec![typed(text, x + a, 100.0)], vec![typed(text, x + b, 101.0)], 500.0);
                assert_eq!(out.len(), 1, "{text} {a}");
            }
        }
        // 只有一边认出来了，就留那一边的
        let one = || vec![typed("跨过接缝的一行字", 200.0, 100.0)];
        assert_eq!(super::stitch(one(), vec![], 280.0).len(), 1);
        assert_eq!(super::stitch(vec![], one(), 280.0).len(), 1);
    }

    /// 汉字的位置是估的，两块差大半个字时，按字对齐也不会重一个、丢一个
    #[test]
    fn joined_by_the_letters_both_tiles_saw() {
        let text = "会议室开会，记得把上周的材料带上，请在十二月三十日之前把这张表交回来";
        let whole = typed(text, 0.0, 100.0);
        let edges = super::unit_edges(&whole);
        for off in [-14.0, -8.0, 0.0, 8.0, 14.0] {
            for seam in (300..420).step_by(7).map(f64::from) {
                let last = edges.iter().rposition(|&e| e <= seam + 110.0).unwrap();
                let first = edges.iter().position(|&e| e >= seam - 110.0).unwrap();
                let mut right = super::slice(&whole, first, edges.len() - 1, &edges);
                super::move_line(&mut right, 1.0, off, 0.0);
                let joined = super::join_at(super::slice(&whole, 0, last, &edges), right, seam);
                assert_eq!(joined.text, text, "差 {off} 接缝 {seam}");
            }
        }
    }

    /// 「日期」紧挨着号码：系统给的两段框叠着，中间的空格一点宽度都没有，右边那块又正好从号码开始
    #[test]
    fn the_space_at_the_joint_is_kept() {
        let word = |start, len, x: f64, width| WordBox { start, len, x, y: 100.0, width, height: 16.0 };
        let left = SysOcrLine {
            words: vec![word(0, 4, 820.0, 28.0), word(5, 2, 852.0, 14.0), word(8, 2, 872.0, 18.5), word(11, 19, 888.0, 128.0)],
            ..typed("2026-12-08 6217156464587734827", 820.0, 100.0)
        };
        let left = SysOcrLine { width: 196.0, ..left };
        for shift in [0.0, 1.0, -2.0] {
            let right = SysOcrLine { words: vec![word(0, 19, 888.0 + shift, 128.0)], width: 128.0, ..typed("6217156464587734827", 888.0 + shift, 100.0) };
            for seam in [870.0, 880.0, 889.0, 900.0, 960.0] {
                assert_eq!(super::join_at(left.clone(), right.clone(), seam).text, left.text, "{shift} {seam}");
            }
        }
        // 两边都带着空格的，也只留一个
        let out = super::join_at(typed("合计 3718 056196 110", 0.0, 100.0), typed("196 11042 元", 130.0, 100.0), 165.0);
        assert_eq!(out.text, "合计 3718 056196 11042 元");
    }

    /// 号码的左边贴着接缝：左边那块切掉了最后一位、认成了别的，右边那块是完整的
    #[test]
    fn the_copy_that_was_not_cut_wins() {
        for start in (940..966).map(f64::from) {
            let cut = SysOcrLine { width: 1079.0 - start, ..typed("440304196209224681", start, 100.0) };
            let full = SysOcrLine { width: 1087.0 - start, ..typed("440304196209224680", start + 2.0, 100.0) };
            let out = super::stitch(vec![cut], vec![full], 960.0);
            assert_eq!(out.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["440304196209224680"], "{start}");
            // 反过来：右端贴着接缝，右边那块切掉了开头
            let end = start + 6.0;
            let full = SysOcrLine { x: end - 130.0, width: 130.0, ..typed("440304196209224680", 0.0, 100.0) };
            let cut = SysOcrLine { x: 841.0, width: end - 841.0, ..typed("140304196209224680", 0.0, 100.0) };
            let out = super::stitch(vec![full], vec![cut], 960.0);
            assert_eq!(out.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["440304196209224680"], "{end}");
        }
    }

    /// 切块漏了一整列、漏了一行的后半截：整张认到过的补回来，已经有的不重复
    #[test]
    fn what_the_tiles_missed_is_filled_in() {
        let seen = |line| Seen { line, flipped: false };
        let whole = [
            seen(typed("张三 13800138000", 40.0, 100.0)),
            seen(typed("13900139000", 900.0, 100.0)),
            seen(typed("合计 310115198005252725", 40.0, 140.0)),
            seen(typed("今天下午三点开会", 40.0, 180.0)),
            Seen { line: typed("0008 CLOO 8CL", 900.0, 180.0), flipped: true },
            Seen { line: typed("0008 CLOO 8CL", 40.0, 180.0), flipped: true },
        ];
        let tiles = vec![typed("张三", 41.0, 101.0), typed("5252725 元", 200.0, 141.0), typed("今天下午三点开会", 43.0, 181.0)];
        let (lines, again) = super::fill_holes(tiles, &whole);
        let texts: Vec<_> = lines.iter().map(|l| l.text.trim()).collect();
        assert_eq!(texts, ["张三", "元", "今天下午三点开会", "13800138000", "13900139000", "合计 310115198005252725"]);
        assert_eq!((lines[3].x, lines[3].words[0].start, lines[3].words[0].len), (90.0, 0, 11));
        // 当成倒着的，切块也没有的才重认
        assert_eq!(again.iter().map(|s| s.line.x).collect::<Vec<_>>(), [900.0]);
    }

    /// 整张已经认全了就不切：切了也多认不出来，白等几秒，接缝上还可能认错
    #[test]
    fn a_page_that_is_already_read_is_not_cut() {
        let mut page = RgbaImage::from_pixel(1920, 400, Rgba([255, 255, 255, 255]));
        // 一行行像字的竖笔；最后一行没认出来
        let row = |page: &mut RgbaImage, y: u32| {
            for x in (100..900).step_by(5) {
                for dy in 0..12 {
                    page.put_pixel(x, y + dy, Rgba([40, 40, 40, 255]));
                }
            }
        };
        (0..8).for_each(|i| row(&mut page, 40 + i * 24));
        // 分栏线、窗口边框不像字
        (0..400).for_each(|y| page.put_pixel(1200, y, Rgba([0, 0, 0, 255])));
        let seen: Vec<Seen> = (0..8).map(|i| Seen { line: line("一行字", 100.0, 38.0 + f64::from(i) * 24.0, 802.0, 16.0), flipped: false }).collect();
        assert!(!super::missed_some(&page, &seen));
        assert!(super::missed_some(&page, &seen[..7]));
        assert!(super::missed_some(&page, &[]));
        // 空白的图没什么可切的
        assert!(!super::missed_some(&RgbaImage::from_pixel(1920, 400, Rgba([255, 255, 255, 255])), &[]));
    }

    /// 重认的行数一次识字一共就这么多，切成几块都算在一起
    #[test]
    fn retries_are_shared_between_tiles() {
        let image = RgbaImage::new(400, 40000);
        let retries = super::Retries::new();
        let tried = std::cell::Cell::new(0);
        for _ in 0..8 {
            let seen = (0..100).map(|i| Seen { line: line("8088", 100.0, f64::from(i) * 60.0, 200.0, 20.0), flipped: true });
            super::turn_upright(&image, seen.collect(), &retries, |_| {
                tried.set(tried.get() + 1);
                Ok(vec![Seen { line: line("8808", 14.0, 10.0, 396.0, 36.0), flipped: false }])
            });
        }
        assert_eq!(tried.get(), super::MAX_RETRIES);
        // 到点了也停
        let late = super::Retries::new();
        assert!(late.take());
        late.until.set(Some(std::time::Instant::now()));
        assert!(!late.take());
    }

    #[test]
    fn words_are_counted_in_utf16() {
        assert_eq!(super::word_ranges("号码 138 2221，a-b"), [(3, 3), (7, 4), (12, 1), (14, 1)]);
        // 表情占两个码元，后面的下标要跟前端的字符串对得上
        assert_eq!(super::word_ranges("🍊AI助手"), [(2, 2)]);
        assert!(super::word_ranges("只有汉字").is_empty());
    }

    #[test]
    fn tall_images_are_tiled() {
        // 普通截图、不太高的图整张认
        assert_eq!(super::tile_height(2560, 1600), 1600);
        assert_eq!(super::tile_height(1200, 3800), 3800);
        assert_eq!(super::tile_height(3000, 5000), 5000);
        // 长截图切块：大约宽的两倍高，每块不超过像素上限
        assert_eq!(super::tile_height(1601, 13897), 3202);
        assert_eq!(super::tile_height(400, 20000), super::TILE_MIN);
        assert!(u64::from(super::tile_height(3800, 32000)) * 3800 <= super::MAX_TILE_PIXELS);
        // 宽到一块装不下几行的不切
        assert_eq!(super::tile_height(20000, 50000), 50000);
    }

    /// 真机烟雾测试：`CHENOCR_SMOKE_IMAGE=图片路径 cargo test -- --ignored smoke_recognize --nocapture`
    #[test]
    #[ignore]
    fn smoke_recognize() {
        let path = std::env::var("CHENOCR_SMOKE_IMAGE").unwrap();
        let image = image::open(&path).unwrap().to_rgba8();
        let started = std::time::Instant::now();
        let lines = super::recognize(&image).unwrap();
        println!(
            "{} lines in {}ms ({}x{})",
            lines.len(),
            started.elapsed().as_millis(),
            image.width(),
            image.height()
        );
        for l in &lines {
            println!(
                "[{:.0},{:.0} {:.0}x{:.0}] {}",
                l.x, l.y, l.width, l.height, l.text
            );
            for word in &l.words {
                println!("    {}+{} x {:.1}..{:.1}", word.start, word.len, word.x, word.x + word.width);
            }
        }
        assert!(!lines.is_empty());
    }
}
