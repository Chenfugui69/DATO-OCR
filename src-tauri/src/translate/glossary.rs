//! 术语表：原词 → 固定译法。对所有翻译源都生效，不依赖哪一家的术语接口（大多数源根本没有）。
//!
//! 做法：
//! - 机翻类的源：翻译前把原文里命中的术语换成占位符 `XQZ<序号>Z`，翻完再把占位符换回固定译法。
//!   选这种样子是因为各家引擎对"大写字母 + 数字"的编号（像型号、代码）几乎都原样保留；花括号、尖括号这类
//!   在网页接口上常被转成全角、拆开或者干脆丢掉。即便如此，引擎还是可能在中间加空格、改小写、转全角、
//!   把数字换成阿拉伯-印度数字、丢掉结尾的 Z —— 还原时这些都认（见 `parse_mark`）。
//! - 占位符被改得认不出、丢了：调用方不带保护重翻一次，再把译文里原样留着的原词换成固定译法
//!   （`apply_after`）；重翻也失败就用这次的结果，但把认不出的占位符残渣删掉，绝不把 `XQZ…` 留给用户。
//! - AI 大模型类的源不用占位符：把命中的术语写进提示词（`prompt_hint`），模型自己会照着译，语序也自然。
//!
//! 匹配规则：拉丁字母一类按词边界（`cat` 不会匹配进 `category`），中日韩、泰文按子串；
//! 长的术语优先，同一段文字只归一个术语（不重叠）。

use std::collections::HashMap;

use sha2::{Digest, Sha256};

use crate::storage::tokenize::is_cjk;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    pub source: String,
    /// 空 = 保持原词不翻（品牌名、代码之类）
    pub target: String,
    pub case_sensitive: bool,
}

impl Term {
    /// 译文里放什么
    pub fn output(&self) -> &str {
        if self.target.trim().is_empty() {
            &self.source
        } else {
            &self.target
        }
    }
}

/// 原文里命中的一处（字节偏移）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub start: usize,
    pub end: usize,
    pub term: usize,
}

/// 换好占位符的原文；`slots[i]` 是第 i 个占位符对应的术语下标
#[derive(Clone, Debug)]
pub struct Protected {
    pub text: String,
    pub slots: Vec<usize>,
}

fn fold(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(a), None) => a,
        // 小写会变成好几个字的（很少见）就不折叠，免得偏移对不上
        _ => c,
    }
}

/// 不靠空格分词的文字（中日韩、泰文、全角符号）：按子串匹配，不看词边界
fn unspaced(c: char) -> bool {
    is_cjk(c)
        || matches!(c as u32,
            0x0E00..=0x0E7F       // 泰文
            | 0x3000..=0x303F     // 中日韩标点
            | 0x31F0..=0x31FF     // 片假名扩展
            | 0xFF00..=0xFFEF) // 全角字符
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() && !unspaced(c)
}

/// 找出原文里命中的术语：长的优先，不重叠，按位置排好。
pub fn find(text: &str, terms: &[Term]) -> Vec<Hit> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    if chars.is_empty() || terms.is_empty() {
        return Vec::new();
    }
    let folded: Vec<char> = chars.iter().map(|&(_, c)| fold(c)).collect();
    let pats: Vec<Vec<char>> = terms
        .iter()
        .map(|t| {
            let s = t.source.trim();
            if t.case_sensitive {
                s.chars().collect()
            } else {
                s.chars().map(fold).collect()
            }
        })
        .collect();
    // 按首字分桶，每个位置只试首字对得上的术语（术语表几百条、原文两万字也很快）
    let mut by_first: HashMap<char, Vec<usize>> = HashMap::new();
    for (i, p) in pats.iter().enumerate() {
        if let Some(&c) = p.first() {
            by_first.entry(c).or_default().push(i);
        }
    }

    // (起始字下标, 字数, 术语下标)
    let mut cands: Vec<(usize, usize, usize)> = Vec::new();
    for i in 0..chars.len() {
        let keys = [chars[i].1, folded[i]];
        for (k, key) in keys.iter().enumerate() {
            if k == 1 && keys[1] == keys[0] {
                break;
            }
            let Some(list) = by_first.get(key) else {
                continue;
            };
            for &ti in list {
                let p = &pats[ti];
                let end = i + p.len();
                if end > chars.len() {
                    continue;
                }
                let same = if terms[ti].case_sensitive {
                    chars[i..end].iter().map(|x| x.1).eq(p.iter().copied())
                } else {
                    folded[i..end] == p[..]
                };
                if !same {
                    continue;
                }
                // 拉丁字母一类按词边界：cat 不能匹配进 category / concat
                if word_char(p[0]) && i > 0 && word_char(chars[i - 1].1) {
                    continue;
                }
                if p.last().is_some_and(|&c| word_char(c))
                    && chars.get(end).is_some_and(|x| word_char(x.1))
                {
                    continue;
                }
                cands.push((i, p.len(), ti));
            }
        }
    }

    // 长的优先；一样长的先到先得，区分大小写的（更精确）优先
    cands.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then(a.0.cmp(&b.0))
            .then(terms[b.2].case_sensitive.cmp(&terms[a.2].case_sensitive))
            .then(a.2.cmp(&b.2))
    });
    let mut taken = vec![false; chars.len()];
    let mut hits = Vec::new();
    for (s, len, ti) in cands {
        let span = &mut taken[s..s + len];
        if span.iter().any(|&t| t) {
            continue;
        }
        span.iter_mut().for_each(|t| *t = true);
        hits.push(Hit {
            start: chars[s].0,
            end: chars.get(s + len).map_or(text.len(), |x| x.0),
            term: ti,
        });
    }
    hits.sort_by_key(|h| h.start);
    hits
}

/// 把命中的术语换成占位符。原文里本来就有像占位符的字样时不保护（还原时分不清），返回 None，
/// 调用方直接翻原文再 `apply_after`。
pub fn protect(text: &str, hits: &[Hit]) -> Option<Protected> {
    if hits.is_empty() || has_mark(text) {
        return None;
    }
    let mut out = String::with_capacity(text.len() + hits.len() * 8);
    let mut last = 0;
    for (i, h) in hits.iter().enumerate() {
        out.push_str(text.get(last..h.start)?);
        // 紧挨着字母数字时隔一个空格：不然引擎会把占位符和旁边的词当成一个词（"微信Pay" → "XQZ0ZPay"）
        if out.chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric()) {
            out.push(' ');
        }
        out.push_str(&format!("XQZ{i}Z"));
        if text
            .get(h.end..)
            .and_then(|s| s.chars().next())
            .is_some_and(|c| c.is_ascii_alphanumeric())
        {
            out.push(' ');
        }
        last = h.end;
    }
    out.push_str(text.get(last..)?);
    Some(Protected {
        text: out,
        slots: hits.iter().map(|h| h.term).collect(),
    })
}

/// 引擎可能把占位符改成的样子都归一：全角 → 半角、阿拉伯-印度数字 → 0-9、大写 → 小写
fn norm(c: char) -> char {
    let code = c as u32;
    let c = match code {
        0xFF10..=0xFF19 | 0xFF21..=0xFF3A | 0xFF41..=0xFF5A => {
            char::from_u32(code - 0xFEE0).unwrap_or(c)
        }
        0x0660..=0x0669 => char::from_u32(code - 0x0660 + 0x30).unwrap_or(c),
        0x06F0..=0x06F9 => char::from_u32(code - 0x06F0 + 0x30).unwrap_or(c),
        _ => c,
    };
    c.to_ascii_lowercase()
}

/// 占位符里面可能被塞进去的东西：各种空格、连字符、下划线
fn gap(c: char) -> bool {
    matches!(
        c,
        ' ' | '\u{3000}' | '\u{a0}' | '\u{200b}' | '\u{2009}' | '\u{202f}' | '-' | '_'
    )
}

enum Mark {
    Slot(usize),
    /// 认得出是占位符的开头，但后面被改坏了
    Junk,
}

/// 从 `i` 开始认一个占位符（宽松）：返回结束位置和认出了什么。
fn parse_mark(c: &[char], i: usize) -> Option<(usize, Mark)> {
    let at = |j: usize| c.get(j).map(|&x| norm(x));
    // 每处最多跳过两个插进来的空白
    let skip = |mut j: usize| {
        let mut k = 0;
        while k < 2 && c.get(j).is_some_and(|&x| gap(x)) {
            j += 1;
            k += 1;
        }
        j
    };
    if at(i) != Some('x') {
        return None;
    }
    let mut j = skip(i + 1);
    if at(j) != Some('q') {
        return None;
    }
    j = skip(j + 1);
    if at(j) != Some('z') {
        return None;
    }
    let head_end = j + 1;
    j = skip(head_end);
    let mut num: usize = 0;
    let mut digits = 0;
    while let Some(d) = at(j).and_then(|x| x.to_digit(10)) {
        num = num.saturating_mul(10).saturating_add(d as usize);
        j += 1;
        digits += 1;
    }
    if digits == 0 {
        return Some((head_end, Mark::Junk));
    }
    // 结尾的 Z：紧贴着的直接吃掉；隔了空格的只有后面不再跟字母时才算（别把下一个词的 z 吃了）
    if at(j) == Some('z') {
        j += 1;
    } else {
        let k = skip(j);
        if k > j && at(k) == Some('z') && !at(k + 1).is_some_and(|x| x.is_ascii_alphabetic()) {
            j = k + 1;
        }
    }
    Some((j, Mark::Slot(num)))
}

fn has_mark(text: &str) -> bool {
    let c: Vec<char> = text.chars().collect();
    (0..c.len()).any(|i| parse_mark(&c, i).is_some())
}

enum Piece {
    Text(String),
    Term(String),
}

/// 横向的空白（不含换行）
fn hspace(c: char) -> bool {
    matches!(c, ' ' | '\u{3000}' | '\u{a0}' | '\u{200b}')
}

/// 拼回去。中日韩文字之间不该有空格：引擎常在占位符两边加空格（"我使用 XQZ0Z 手机"），
/// 填进来的译法和旁边的字都是中日韩文字时把这种空格去掉；别的情况照引擎给的留着。
fn join(pieces: &[Piece]) -> String {
    let mut out = String::new();
    for (i, piece) in pieces.iter().enumerate() {
        match piece {
            Piece::Term(t) => out.push_str(t),
            Piece::Text(s) => {
                let after_term = i > 0 && matches!(pieces[i - 1], Piece::Term(_));
                let before = match pieces.get(i + 1) {
                    Some(Piece::Term(t)) => t.chars().next(),
                    _ => None,
                };
                let mut s = s.as_str();
                if after_term && out.chars().next_back().is_some_and(unspaced) {
                    let rest = s.trim_start_matches(hspace);
                    if rest.chars().next().or(before).is_some_and(unspaced) {
                        s = rest;
                    }
                }
                if before.is_some_and(unspaced) {
                    let rest = s.trim_end_matches(hspace);
                    let left = rest.chars().next_back().or_else(|| out.chars().next_back());
                    if left.is_some_and(unspaced) {
                        s = rest;
                    }
                }
                out.push_str(s);
            }
        }
    }
    out
}

/// 把译文里的占位符换回固定译法。每个占位符都找回来了 → Ok；有丢的、改坏的 → Err（里面是尽量还原、
/// 删掉了残渣的译文，调用方重翻失败时拿它兜底）。
pub fn restore(out: &str, p: &Protected, terms: &[Term]) -> Result<String, String> {
    let c: Vec<char> = out.chars().collect();
    let mut pieces = Vec::new();
    let mut buf = String::new();
    let mut seen = vec![false; p.slots.len()];
    let mut broken = false;
    let mut i = 0;
    while i < c.len() {
        match parse_mark(&c, i) {
            Some((end, Mark::Slot(n))) => {
                match p.slots.get(n).and_then(|&t| terms.get(t)) {
                    Some(term) => {
                        pieces.push(Piece::Text(std::mem::take(&mut buf)));
                        pieces.push(Piece::Term(term.output().to_string()));
                        seen[n] = true;
                    }
                    // 序号对不上（引擎把数字改了）：当残渣删掉
                    None => broken = true,
                }
                i = end;
            }
            Some((end, Mark::Junk)) => {
                broken = true;
                i = end;
            }
            None => {
                buf.push(c[i]);
                i += 1;
            }
        }
    }
    pieces.push(Piece::Text(buf));
    let text = join(&pieces);
    if broken || seen.iter().any(|s| !s) {
        Err(text)
    } else {
        Ok(text)
    }
}

/// 删掉占位符残渣（不管认不认得出序号）
fn strip_marks(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < c.len() {
        match parse_mark(&c, i) {
            Some((end, _)) => i = end,
            None => {
                out.push(c[i]);
                i += 1;
            }
        }
    }
    out
}

/// 不带保护翻出来的译文：里面原样留着的原词（品牌名、没翻的专有名词）换成固定译法，顺便删掉占位符残渣。
/// 机翻自己译出来的别的说法认不出来，这是兜底，不保证每个术语都生效。
pub fn apply_after(out: &str, terms: &[Term]) -> String {
    let hits = find(out, terms);
    let mut s = String::with_capacity(out.len());
    let mut last = 0;
    for h in hits {
        let (Some(before), Some(term)) = (out.get(last..h.start), terms.get(h.term)) else {
            continue;
        };
        s.push_str(before);
        s.push_str(term.output());
        last = h.end;
    }
    s.push_str(out.get(last..).unwrap_or_default());
    strip_marks(&s)
}

fn used(hits: &[Hit]) -> Vec<usize> {
    let mut used: Vec<usize> = hits.iter().map(|h| h.term).collect();
    used.sort_unstable();
    used.dedup();
    used
}

/// 写进 AI 翻译提示词的术语（只写这段原文里出现了的，免得提示词太长）
pub fn prompt_hint(terms: &[Term], hits: &[Hit]) -> String {
    let used = used(hits);
    if used.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "\n\nGlossary: always translate the following terms exactly as given (source => translation), \
         keeping the rest of the sentence natural:",
    );
    for t in used.iter().filter_map(|&i| terms.get(i)) {
        s.push_str(&format!("\n- {} => {}", t.source.trim(), t.output().trim()));
    }
    s
}

/// 这段原文用到的术语的指纹，拼进翻译缓存的键：改了术语表（加了词、换了译法）就不会命中旧缓存；
/// 没用到术语时是空的，和没有术语表时的键一样。
pub fn fingerprint(terms: &[Term], hits: &[Hit]) -> String {
    let used = used(hits);
    if used.is_empty() {
        return String::new();
    }
    let mut h = Sha256::new();
    for t in used.iter().filter_map(|&i| terms.get(i)) {
        h.update(t.source.as_bytes());
        h.update([0x1f]);
        h.update(t.output().as_bytes());
        h.update([u8::from(t.case_sensitive), 0x1e]);
    }
    h.finalize()
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 批量导入：一行一条 `原词=译法`（也认 `=>`、`→`、制表符）；空行和 `#` 开头的行跳过。
/// 返回解析出的条目和认不出的行数。
pub fn parse_import(text: &str) -> (Vec<(String, String)>, usize) {
    const SEPS: &[&str] = &["=>", "→", "=", "\t"];
    let mut out = Vec::new();
    let mut bad = 0;
    for line in text.lines() {
        let line = line.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\t'));
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        // 取最靠前的分隔符；同一位置的取长的（"=>" 优先于 "="）
        let sep = SEPS
            .iter()
            .filter_map(|s| line.find(s).map(|i| (i, *s)))
            .min_by(|a, b| a.0.cmp(&b.0).then(b.1.len().cmp(&a.1.len())));
        let Some((i, s)) = sep else {
            bad += 1;
            continue;
        };
        let source = line[..i].trim();
        let target = line[i + s.len()..].trim();
        if source.is_empty() {
            bad += 1;
            continue;
        }
        out.push((source.to_string(), target.to_string()));
    }
    (out, bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(source: &str, target: &str) -> Term {
        Term {
            source: source.into(),
            target: target.into(),
            case_sensitive: false,
        }
    }

    fn matched<'a>(text: &'a str, hits: &[Hit]) -> Vec<&'a str> {
        hits.iter().map(|h| &text[h.start..h.end]).collect()
    }

    /// 原文 → 占位符 → 假装引擎把它改成 `engine` 的样子 → 还原
    fn roundtrip(text: &str, terms: &[Term], engine: impl Fn(&str) -> String) -> Result<String, String> {
        let hits = find(text, terms);
        let p = protect(text, &hits).unwrap();
        restore(&engine(&p.text), &p, terms)
    }

    #[test]
    fn latin_terms_match_on_word_boundaries_only() {
        let terms = [term("cat", "猫")];
        let text = "A cat, a category, concat and CAT.";
        assert_eq!(matched(text, &find(text, &terms)), ["cat", "CAT"]);
        // 区分大小写
        let cs = [Term {
            case_sensitive: true,
            ..term("Apple", "苹果")
        }];
        assert_eq!(matched("apple Apple APPLE", &find("apple Apple APPLE", &cs)), ["Apple"]);
        // 夹在中文里的英文词照样认
        assert_eq!(matched("我的cat很胖", &find("我的cat很胖", &terms)), ["cat"]);
        // 带数字、连字符的边界
        assert!(find("cat2 2cat", &terms).is_empty());
        assert_eq!(matched("cat-like", &find("cat-like", &terms)), ["cat"]);
    }

    #[test]
    fn cjk_terms_match_as_substrings() {
        let terms = [term("苹果", "Apple"), term("ラーメン", "ramen")];
        let text = "我喜欢苹果手机，也喜欢ラーメン屋";
        assert_eq!(matched(text, &find(text, &terms)), ["苹果", "ラーメン"]);
    }

    #[test]
    fn longer_terms_win_and_hits_do_not_overlap() {
        let terms = [term("York", "约克"), term("New York City", "纽约市"), term("New York", "纽约")];
        let text = "New York City is not York, nor New York state.";
        let hits = find(text, &terms);
        assert_eq!(matched(text, &hits), ["New York City", "York", "New York"]);
        assert_eq!(hits.iter().map(|h| h.term).collect::<Vec<_>>(), [1, 0, 2]);

        // 一样长、互相重叠：靠前的那个
        let terms = [term("果手机", "x"), term("苹果手", "y")];
        let hits = find("苹果手机", &terms);
        assert_eq!(matched("苹果手机", &hits), ["苹果手"]);
    }

    #[test]
    fn empty_target_keeps_the_source_word() {
        let t = term("Kubernetes", "");
        assert_eq!(t.output(), "Kubernetes");
        let r = roundtrip("Deploy on Kubernetes now", &[t], |s| s.replace("Deploy on", "部署到").replace(" now", "吧"));
        // 拉丁字母的译法两边：引擎给的空格照留
        assert_eq!(r.unwrap(), "部署到 Kubernetes吧");
    }

    #[test]
    fn placeholders_survive_untouched() {
        let terms = [term("Apple", "苹果"), term("iPhone", "爱疯")];
        let r = roundtrip("I use Apple and iPhone.", &terms, |s| {
            assert_eq!(s, "I use XQZ0Z and XQZ1Z.");
            "我用XQZ0Z和XQZ1Z。".into()
        });
        assert_eq!(r.unwrap(), "我用苹果和爱疯。");
    }

    #[test]
    fn placeholders_with_inserted_spaces_lowercase_and_fullwidth() {
        let terms = [term("Apple", "苹果")];
        // 引擎在两边、中间加空格：中文里多出来的空格去掉
        let r = roundtrip("I use Apple phones", &terms, |_| "我使用 XQZ 0 Z 手机".into());
        assert_eq!(r.unwrap(), "我使用苹果手机");
        // 改成小写
        let r = roundtrip("I use Apple phones", &terms, |_| "我使用xqz0z手机".into());
        assert_eq!(r.unwrap(), "我使用苹果手机");
        // 全角
        let r = roundtrip("I use Apple phones", &terms, |_| "我使用ＸＱＺ０Ｚ手机".into());
        assert_eq!(r.unwrap(), "我使用苹果手机");
        // 丢了结尾的 Z
        let r = roundtrip("I use Apple phones", &terms, |_| "我使用XQZ0手机".into());
        assert_eq!(r.unwrap(), "我使用苹果手机");
        // 连字符、阿拉伯-印度数字
        let r = roundtrip("I use Apple phones", &terms, |_| "استخدم XQZ-٠-Z هاتف".into());
        assert_eq!(r.unwrap(), "استخدم 苹果 هاتف");
    }

    #[test]
    fn spaces_are_kept_around_latin_targets() {
        let terms = [term("苹果", "Apple")];
        let r = roundtrip("我用苹果手机", &terms, |s| {
            assert_eq!(s, "我用XQZ0Z手机");
            "I use XQZ0Z phones".into()
        });
        assert_eq!(r.unwrap(), "I use Apple phones");
        // 隔了空格的 z 不能被当成结尾吃掉
        let r = roundtrip("我用苹果手机", &terms, |_| "I use XQZ0 zoom phones".into());
        assert_eq!(r.unwrap(), "I use Apple zoom phones");
    }

    #[test]
    fn placeholders_get_a_space_next_to_ascii_letters() {
        let terms = [term("微信", "WeChat"), term("支付", "pay")];
        let hits = find("用微信Pay", &terms);
        let p = protect("用微信Pay", &hits).unwrap();
        assert_eq!(p.text, "用XQZ0Z Pay");
        // 紧挨着的两个中文术语之间也隔开
        let hits = find("微信支付", &terms);
        assert_eq!(protect("微信支付", &hits).unwrap().text, "XQZ0Z XQZ1Z");
        let r = restore("XQZ0Z XQZ1Z", &protect("微信支付", &hits).unwrap(), &terms);
        assert_eq!(r.unwrap(), "WeChat pay");
        let terms = [term("微信", "微信"), term("支付", "支付")];
        let hits = find("微信支付", &terms);
        let r = restore("XQZ0Z XQZ1Z", &protect("微信支付", &hits).unwrap(), &terms);
        assert_eq!(r.unwrap(), "微信支付");
    }

    #[test]
    fn lost_or_broken_placeholders_are_reported_without_leftovers() {
        let terms = [term("Apple", "苹果"), term("Google", "谷歌")];
        // 第二个被引擎丢了
        let r = roundtrip("Apple and Google", &terms, |_| "XQZ0Z和".into());
        assert_eq!(r.unwrap_err(), "苹果和");
        // 数字被改没了：残渣删掉
        let r = roundtrip("Apple and Google", &terms, |_| "XQZ0Z和XQZ号".into());
        let partial = r.unwrap_err();
        assert!(!partial.to_ascii_lowercase().contains("xqz"), "{partial}");
        // 序号被改成不存在的
        let r = roundtrip("Apple and Google", &terms, |_| "XQZ0Z和XQZ7Z".into());
        assert_eq!(r.unwrap_err(), "苹果和");
        // 整个都没了
        let r = roundtrip("Apple", &terms, |_| "苹果公司".into());
        assert_eq!(r.unwrap_err(), "苹果公司");
    }

    #[test]
    fn source_that_already_looks_like_a_placeholder_is_not_protected() {
        let terms = [term("Apple", "苹果")];
        let text = "Apple code XQZ1Z";
        assert!(protect(text, &find(text, &terms)).is_none());
        assert!(protect("no hits", &[]).is_none());
    }

    #[test]
    fn apply_after_replaces_untranslated_terms_and_strips_marks() {
        let terms = [term("Kubernetes", "K8s"), term("cat", "猫")];
        assert_eq!(apply_after("在 Kubernetes 上部署", &terms), "在 K8s 上部署");
        assert_eq!(apply_after("分类 category", &terms), "分类 category");
        assert_eq!(apply_after("残渣 XQZ3Z 在这", &terms), "残渣  在这");
    }

    #[test]
    fn prompt_hint_and_fingerprint_cover_only_used_terms() {
        let terms = [term("Apple", "苹果"), term("Google", "谷歌")];
        let hits = find("Apple Apple", &terms);
        let hint = prompt_hint(&terms, &hits);
        assert!(hint.contains("- Apple => 苹果"));
        assert!(!hint.contains("Google"));
        assert_eq!(hint.matches("Apple =>").count(), 1);
        assert!(prompt_hint(&terms, &[]).is_empty());

        let a = fingerprint(&terms, &hits);
        assert!(!a.is_empty());
        assert!(fingerprint(&terms, &[]).is_empty());
        let changed = [term("Apple", "苹果公司"), term("Google", "谷歌")];
        assert_ne!(a, fingerprint(&changed, &find("Apple Apple", &changed)));
        // 没用到的术语改了，指纹不变（缓存照样能命中）
        let other = [term("Apple", "苹果"), term("Google", "Alphabet")];
        assert_eq!(a, fingerprint(&other, &find("Apple Apple", &other)));
    }

    #[test]
    fn import_lines() {
        let (items, bad) = parse_import(
            "\u{feff}Apple=苹果\n  # 注释\n\nGoogle => 谷歌\nKubernetes=\nTensor\t张量\n小明→Xiao Ming\n没有分隔符\n=缺原词\na=b=c",
        );
        assert_eq!(
            items,
            [
                ("Apple".to_string(), "苹果".to_string()),
                ("Google".into(), "谷歌".into()),
                ("Kubernetes".into(), String::new()),
                ("Tensor".into(), "张量".into()),
                ("小明".into(), "Xiao Ming".into()),
                ("a".into(), "b=c".into()),
            ]
        );
        assert_eq!(bad, 2);
    }

    #[test]
    fn long_text_with_many_terms_is_fast_enough() {
        let terms: Vec<Term> = (0..500).map(|i| term(&format!("term{i}"), &format!("词{i}"))).collect();
        let text = "lorem term42 ipsum 中文 term7 ".repeat(800);
        let hits = find(&text, &terms);
        assert_eq!(hits.len(), 1600);
        let p = protect(&text, &hits).unwrap();
        assert!(restore(&p.text, &p, &terms).is_ok());
    }
}
