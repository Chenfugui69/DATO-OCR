//! 本地语言检测（规格 04 §7）：先本地判断，省一次网络请求。结果只是默认值，界面上可改。
//!
//! 有两套：`detect` 给一个答案，翻译方向、截图翻译用；`possible` 给"可能是哪几种"，只给划词的
//! "这种语言不弹圆点"用。后者要认准的是"这段话是不是用户自己的语言"：中文里夹着产品名、网址、长编号
//! 照样是中文，按字母个数算比例会被那些东西淹掉。

use encoding_rs::{BIG5, GBK, SHIFT_JIS};

use super::worth;

/// 只在简体里出现的常用字、只在繁体里出现的常用字（各两三百个）。中文按哪边的字多分简繁
const SIMPLIFIED_ONLY: &str = "这个们来时说对会过还从么为国学开关问题实体点头东车马门见长电话语发现经让应该觉当变认处义区书买卖写听读观欢显钱样边动结乐际传务旧广华选择号据队级导总环张无术吗风飞鸟鱼龙红绿蓝黄万与业丝两严临举习乡乱争亏亚产亲亿仅仓仪价众优伟伤伦侦债倾储儿党兰兴养册军农决况净减凤击刘则刚创删别剧劝办励劳势医协单卫却厂历厅压县参双叹吓启员响团园围图圆场坏块坚备复够夹夺奋奖妇妈宁宝审宽宾寻将尔尘层属岁岛币师带帮庆库废异弃弯弹归录忆忧怀态恋恶惊愿戏战扩扫扬护报担拥挂挡挤挥损换摄摆敌数断晋暂机杀杂权条杨极构枪档桥检楼标树欧毕气汇汉汤没沟泪泽洁浅测济浓涂润涨渐温湾湿满灭灯灵灾炉烟热爱状独猎猪献画疗盐监盖盘础确礼离种积称稳穷竞笔签简类粮紧约纪纯纸线练组细织终给络统继续维编网罗职联脑脚脸节艺苏药获营虑虚虽补装规视览计订讨训议记讲许论设访证评识诉词译试诗诚询详误请课谁调谈谢贝负财责败货质购贵费资赛赶趋跃践转轮软轻载较辆达迁运进远违连迟递遗邮释针钟钢铁银链销锁错键镇闭闲间闻阅阳阴阵阶陆陈险随隐难雾韩页顶项顺须顾顿预领频颜额饭饮馆驾验骑鲁鲜鸡麦齐龄";
const TRADITIONAL_ONLY: &str = "這個們來時說對會後過還從麼為國學開關問題實體點頭東車馬門見長電話語發現經裡讓應該覺當變認處義區書買賣寫聽讀觀歡顯錢樣邊動結樂際傳務舊廣華選擇號據隊級導總環張無術嗎風飛鳥魚龍紅綠藍黃萬與業絲兩嚴臨舉習鄉亂爭虧雲亞產親億僅倉儀價眾優偉傷倫餘偵債傾儲兒黨蘭興養冊軍農衝決況淨準減幾鳳擊劉則剛創刪別劇勸辦勵勞勢醫協單衛卻廠歷廳壓縣參雙葉嘆嚇啟員響團園圍圖圓場壞塊堅備復夠夾奪奮獎婦媽寧寶審寬賓尋將爾塵層屬歲島幣師帶幫慶庫廢異棄彎彈歸錄憶憂懷態戀惡驚願戲戰擴掃揚護報擔擁掛擋擠揮損換攝擺敵數斷晉暫機殺雜權條楊極構槍檔橋檢樓標樹歐畢氣匯漢湯沒溝淚澤潔淺測濟濃塗潤漲漸溫灣濕滿滅燈靈災爐煙熱愛狀獨獵豬獻畫療鹽監蓋盤礎確禮離種積稱穩窮競筆簽簡類糧緊約紀純紙線練組細織終給絡統繼續維編網羅職聯腦腳臉節藝蘇藥獲營慮虛雖補裝規視覽計訂討訓議記講許論設訪證評識訴詞譯試詩誠詢詳誤請課誰調談謝貝負財責敗貨質購貴費資賽趕趨躍踐轉輪軟輕載較輛達遷運進遠違連遲遞遺郵釋針鐘鋼鐵銀鏈銷鎖錯鍵鎮閉閒間聞閱陽陰陣階陸陳險隨隱難霧韓頁頂項順須顧頓預領頻顏額飯飲館駕驗騎魯鮮雞麥齊齡";

/// 中文是繁体（zh-TW）还是简体（zh）：两边独有的字哪边多。都没有（"中文"这种两边一样的字）算简体
fn chinese_variant(text: &str) -> &'static str {
    let (mut simp, mut trad) = (0, 0);
    for c in text.chars() {
        if SIMPLIFIED_ONLY.contains(c) {
            simp += 1;
        } else if TRADITIONAL_ONLY.contains(c) {
            trad += 1;
        }
    }
    if trad > simp {
        "zh-TW"
    } else {
        "zh"
    }
}

pub fn detect(text: &str) -> &'static str {
    let mut total = 0usize;
    let (mut han, mut kana, mut hangul, mut cyrillic, mut arabic, mut thai) = (0, 0, 0, 0, 0, 0);
    for c in text.chars().filter(|c| c.is_alphanumeric()) {
        total += 1;
        match c as u32 {
            0x3040..=0x30FF | 0x31F0..=0x31FF => kana += 1,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => han += 1,
            0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F => hangul += 1,
            0x0400..=0x04FF => cyrillic += 1,
            0x0600..=0x06FF => arabic += 1,
            0x0E00..=0x0E7F => thai += 1,
            _ => {}
        }
    }
    if total == 0 {
        return "en";
    }
    let ratio = |n: usize| n as f64 / total as f64;
    let cjk = han + kana + hangul;
    if ratio(cjk) > 0.2 {
        // 有假名就是日文（日文里也大量用汉字）；有谚文就是韩文
        if kana > 0 && ratio(kana) > 0.05 {
            return "ja";
        }
        if hangul > han {
            return "ko";
        }
        return chinese_variant(text);
    }
    if ratio(cyrillic) > 0.2 {
        return "ru";
    }
    if arabic > 0 && ratio(arabic) > 0.2 {
        return "ar";
    }
    if thai > 0 && ratio(thai) > 0.2 {
        return "th";
    }
    "en"
}

/// 这个汉字在简体（GB2312）、繁体（Big5）、日文（JIS 第一水准）的常用字里有没有
fn han_sets(c: char) -> [bool; 3] {
    let mut utf8 = [0u8; 4];
    let s = c.encode_utf8(&mut utf8);
    let two = |enc: &'static encoding_rs::Encoding| {
        let (b, _, bad) = enc.encode(s);
        (!bad && b.len() == 2).then(|| (b[0], b[1]))
    };
    [
        two(GBK).is_some_and(|(a, b)| (0xB0..=0xF7).contains(&a) && b >= 0xA1),
        two(BIG5).is_some_and(|(a, _)| (0xA4..=0xF9).contains(&a)),
        two(SHIFT_JIS).is_some_and(|(a, _)| (0x88..=0x98).contains(&a)),
    ]
}

fn is_han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x323AF)
}

/// 假名。中点、迭代号、长音不算：中文和颜文字里也用
fn is_kana(c: char) -> bool {
    matches!(c as u32, 0x3041..=0x3096 | 0x30A1..=0x30FA | 0x31F0..=0x31FF | 0xFF66..=0xFF9D)
}

fn is_hangul(c: char) -> bool {
    matches!(c as u32, 0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F)
}

/// 英文虚词。产品名、术语里很少有，凑得出两个的多半是一句英文
const ENGLISH_GLUE: &[&str] = &[
    "the", "an", "is", "are", "was", "were", "be", "been", "am", "to", "of", "in", "on", "at", "for", "with",
    "from", "by", "and", "or", "but", "not", "you", "he", "she", "it", "we", "they", "me", "my", "your", "his",
    "her", "its", "our", "their", "this", "that", "these", "those", "will", "would", "can", "could", "should",
    "does", "did", "have", "has", "had", "how", "what", "when", "where", "who", "why", "which", "if", "as",
];

/// 有这些字的是一句中文，哪怕里面引了一长句英文。只收地名、人名里几乎不会有的
const CHINESE_GLUE: &str = "的了吗呢么把被这那是就也很没這沒麼嗎";

/// `first`：整段的第一个词（开头的 "A" 是冠词，别处的多半是编号）
fn is_english_glue(word: &str, first: bool) -> bool {
    let w = word.trim_matches(|c: char| !c.is_alphanumeric());
    match w {
        "I" | "a" => true,
        "A" => first,
        // 全大写的多半是缩写（IT、US、OR 门），不算
        _ => !w.chars().skip(1).any(char::is_uppercase) && ENGLISH_GLUE.contains(&w.to_ascii_lowercase().as_str()),
    }
}

/// 一段字里各种文字有多少：东亚文字一个字算一个，外文一个词算一个
#[derive(Default)]
struct Count {
    han: Vec<char>,
    kana: usize,
    hangul: usize,
    latin: usize,
    cyrillic: usize,
    arabic: usize,
    thai: usize,
    /// 英文虚词（也算在 `latin` 里）
    glue: usize,
    /// 东亚文字被外文隔成了几段
    runs: usize,
    /// 开头是外文；结尾是东亚文字。只看算数的字，网址、编号不看
    foreign_first: bool,
    east_last: Option<bool>,
}

impl Count {
    /// 又看到一个算数的字
    fn saw(&mut self, east: bool) {
        self.foreign_first |= self.east_last.is_none() && !east;
        self.runs += usize::from(east && self.east_last != Some(true));
        self.east_last = Some(east);
    }

    fn end_word(&mut self, word: &mut String) {
        // 网址、邮箱、文件名、编号、变量名不是"哪种语言的字"，不算数
        if !word.is_empty() && !worth::is_link(word) && !worth::is_machine_token(word) {
            if let Some(c) = word.chars().find(|c| c.is_alphabetic()) {
                match c as u32 {
                    0x0400..=0x052F => self.cyrillic += 1,
                    0x0590..=0x08FF => self.arabic += 1,
                    _ => {
                        self.latin += 1;
                        self.glue += usize::from(is_english_glue(word, self.east_last.is_none()));
                    }
                }
                // 全大写的（EDT、XL、CA）多半是规格、缩写：算一个外文词，但不当成句子的开头结尾
                let caps = word.chars().nth(1).is_some()
                    && word.chars().any(char::is_uppercase)
                    && !word.chars().any(char::is_lowercase);
                if !caps {
                    self.saw(false);
                }
            }
        }
        word.clear();
    }

    fn of(text: &str) -> Self {
        let mut n = Self::default();
        // 再长也看得出来了
        let chars: Vec<char> = text.chars().take(2000).collect();
        let near_east = |c: Option<&char>| c.is_some_and(|&c| is_han(c) || is_kana(c) || c == 'ー');
        let mut word = String::new();
        for (i, &c) in chars.iter().enumerate() {
            let thai = matches!(c as u32, 0x0E00..=0x0E7F);
            // 空白、中文标点、弯引号都断开
            let gap = c.is_whitespace() || (!c.is_ascii() && !c.is_alphanumeric() && c != '\u{2019}');
            if !(is_han(c) || is_kana(c) || is_hangul(c) || thai || gap) {
                word.push(c);
                continue;
            }
            n.end_word(&mut word);
            if is_han(c) {
                n.han.push(c);
                n.saw(true);
            } else if is_kana(c) {
                // 单独一个、两边都不挨着字的假名是颜文字里的
                if near_east(chars.get(i + 1)) || (i > 0 && near_east(chars.get(i - 1))) {
                    n.kana += 1;
                    n.saw(true);
                }
            } else if is_hangul(c) {
                n.hangul += 1;
                n.saw(true);
            } else if thai {
                n.thai += 1;
                n.saw(false);
            }
        }
        n.end_word(&mut word);
        n
    }

    /// 外文句子里夹着中文名（"How to use 支付宝 in Europe"）：汉字占得再多也是外文。
    ///
    /// 两种看法：有两个以上英文虚词，或者开头结尾都是外文；而且外文词得比中文段多，"in 和 on 的用法"这种
    /// 是中文在说英文。中文带着自己的虚词（"的、了、吗"）时要两样都占才算，不然是中文里引了一句英文
    fn foreign_sentence(&self, words: usize, east: usize) -> bool {
        let chinese = self.kana > 0 || self.han.iter().any(|&c| CHINESE_GLUE.contains(c));
        let around = self.foreign_first && self.east_last == Some(false);
        let glued = self.glue >= 2 && (self.foreign_first || words > east);
        words > self.runs && if chinese { around && glued } else { around || glued }
    }
}

/// `possible` 认得出来的语言。设置页"这些语言不弹"能选的就是这几种（SelectionPage.tsx 的 SKIP_LANGS）
pub const LANGUAGES: [&str; 8] = ["zh", "zh-TW", "en", "ja", "ko", "ru", "ar", "th"];

/// 这段字可能是哪几种语言（"这种语言不弹圆点"用）。两边写法一样的汉字（"日本"）给几个；
/// 一个字都没有（全是数字、网址）给空的。
pub fn possible(text: &str) -> Vec<&'static str> {
    let n = Count::of(text);
    let han = n.han.len();
    let east = han + n.kana + n.hangul;
    // 泰文词之间不空格，按四个字母一个词估
    let thai = n.thai.div_ceil(4);
    let words = n.latin + n.cyrillic + n.arabic + thai;
    if east + words == 0 {
        return vec![];
    }
    // 东亚文字占三成就算东亚的：中文里夹产品名、术语很常见
    if east * 10 >= (east + words) * 3 && !n.foreign_sentence(words, east) {
        if n.hangul > han + n.kana {
            return vec!["ko"];
        }
        let mut hit = [0usize; 3];
        for &c in &n.han {
            for (h, ok) in hit.iter_mut().zip(han_sets(c)) {
                *h += usize::from(ok);
            }
        }
        let best = hit.into_iter().max().unwrap_or(0);
        // 长文里允许 2% 的生僻字
        let near = |i: usize| hit[i] * 50 >= best * 49;
        if n.kana > 0 && (near(2) || n.kana * 10 >= (han + n.kana) * 3) {
            return vec!["ja"];
        }
        return [(0, "zh"), (1, "zh-TW"), (2, "ja")]
            .into_iter()
            .filter(|&(i, _)| near(i))
            .map(|(_, lang)| lang)
            .collect();
    }
    let top = n.latin.max(n.cyrillic).max(n.arabic).max(thai);
    vec![if top == n.latin {
        "en"
    } else if top == n.cyrillic {
        "ru"
    } else if top == n.arabic {
        "ar"
    } else {
        "th"
    }]
}

/// 默认目标语言：中文 → 英文，其他 → 中文。
pub fn default_target(source: &str) -> &'static str {
    if source == "zh" || source == "zh-TW" {
        "en"
    } else {
        "zh"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_languages() {
        assert_eq!(detect("这是一段中文 with some English"), "zh");
        assert_eq!(detect("這是一段繁體中文的說明，請選擇語言"), "zh-TW");
        assert_eq!(detect("这是一段简体中文的说明，请选择语言"), "zh");
        assert_eq!(detect("中文"), "zh");
        assert_eq!(detect("The quick brown fox"), "en");
        assert_eq!(detect("これは日本語の文章です"), "ja");
        assert_eq!(detect("안녕하세요 반갑습니다"), "ko");
        assert_eq!(detect("Привет, как дела?"), "ru");
        assert_eq!(detect("12345 !!!"), "en");
        assert_eq!(default_target("zh"), "en");
        assert_eq!(default_target("ja"), "zh");
    }

    /// 只开"系统语言（简体中文）"时弹不弹：简繁都不弹
    const CHINESE: &[&str] = &["zh", "zh-TW"];

    fn pops(text: &str, skip: &[&str]) -> bool {
        worth::worth_translating(text) && !possible(text).iter().any(|l| skip.contains(l))
    }

    #[test]
    fn tells_chinese_from_the_rest() {
        const ANY: &[&str] = &["zh", "zh-TW", "ja"];
        let rows: &[(&str, &[&str], bool)] = &[
            ("这款防晒霜适合敏感肌使用吗？", &["zh"], false),
            ("退款", ANY, false),
            ("好", ANY, false),
            ("订单 20261224 已发货", &["zh"], false),
            // 长编号、网址、文件名不算数
            ("订单号：3456789012345678", &["zh"], false),
            ("快递单号 SF1234567890123", &["zh"], false),
            ("详见 https://example.com/docs/getting-started", &["zh"], false),
            ("邮箱：someone.long@example.com", &["zh"], false),
            ("打开 settings-round1.json 看看", &["zh"], false),
            // 中文里夹英文词
            ("点击 Settings 打开设置", &["zh"], false),
            ("用 TypeScript 写的", &["zh", "ja"], false),
            ("安装 Visual Studio Code", &["zh", "ja"], false),
            ("苹果发布了 iPhone 17 Pro Max", &["zh"], false),
            ("运行 npm install 之后再试", &["zh"], false),
            ("把 WebView2 的 user data folder 换掉", &["zh"], false),
            ("SelectionEvent::Selected 的 text 是 None", ANY, false),
            ("SK-II Facial Treatment Essence 神仙水 230ml", ANY, false),
            ("他在信里写道：“I will be back soon.”，然后就走了。", &["zh", "ja"], false),
            ("Settings 设置", &["zh"], false),
            // 繁体、两边一样的
            ("這款防曬霜適合敏感肌使用嗎？", &["zh-TW"], false),
            ("臺灣", &["zh-TW"], false),
            ("台北", ANY, false),
            ("乾隆皇帝", ANY, false),
            ("日本", ANY, false),
            // 夹个假名、颜文字还是中文
            ("鲜の每日", &["zh"], false),
            ("好的 ヽ(°▽°)ノ", ANY, false),
            // 外文
            ("The quick brown fox jumps over the lazy dog.", &["en"], true),
            ("refund", &["en"], true),
            ("Welcome to 北京, the capital of China", &["en"], true),
            ("The word “你好” means hello in Chinese", &["en"], true),
            ("他说 I would like to cancel my order and get a full refund", &["en"], true),
            ("この商品は送料無料です", &["ja"], true),
            ("VSCodeのインストール", &["ja"], true),
            ("東京駅", &["ja"], true),
            ("営業時間", &["ja"], true),
            ("会議室", &["ja"], true),
            ("経済対策", &["ja"], true),
            ("안녕하세요 반갑습니다", &["ko"], true),
            ("iPhone 케이스", &["ko"], true),
            ("Привет, как дела?", &["ru"], true),
            ("Bonjour, comment ça va ?", &["en"], true),
            ("Xin chào các bạn", &["en"], true),
            ("สวัสดีครับ", &["th"], true),
            ("مرحبا بالعالم", &["ar"], true),
            // 不值得翻的
            ("13800000000", &[], false),
            ("——？！👍", &[], false),
            ("https://example.com/a", &[], false),
            ("const a = await foo(b);", &["en"], false),
        ];
        for &(text, langs, pop) in rows {
            assert_eq!(possible(text), langs, "认成了别的：{text}");
            assert_eq!(pops(text, CHINESE), pop, "{}：{text}", if pop { "该弹" } else { "不该弹" });
        }
    }

    /// 外文句子里夹着中文名还是外文；中文里引英文、说英文的还是中文
    #[test]
    fn chinese_names_inside_foreign_sentences() {
        for text in [
            "How to use 支付宝 in Europe",
            "I met 王小明 in Berlin last week",
            "Flights from London to 上海浦东",
            "Where is 北京大学第一医院?",
            "A trip to 王府井 with my parents",
            "How to get to 和平饭店",
            "What does 怎么了 mean in English?",
            "Try 小笼包 near 南京东路 station tomorrow",
            "Как использовать 支付宝 в Европе",
        ] {
            assert!(pops(text, CHINESE), "该弹：{text}");
        }
        for text in [
            "请把 README 里的 install 步骤更新一下",
            "他在信里写道：“I will be back soon.”",
            "to be or not to be 是莎士比亚的名句",
            "is 和 are 的区别",
            "in 和 on 怎么用",
            "请用 the 和 a 填空",
            "TypeScript 的 type 和 interface 有什么 difference",
            "微软 To Do 清单",
            "IT 部门 OR 财务部",
            "Dior 迪奥 Miss Dior 花漾淡香水 EDT 100ml",
        ] {
            assert!(!pops(text, CHINESE), "不该弹：{text}");
        }
    }

    /// 只勾下面某一种语言时
    #[test]
    fn picks_one_language() {
        for (skip, text, pop) in [
            ("ja", "東京駅", false),
            ("ja", "会議室", false),
            ("ja", "日本", false),
            ("ja", "圖書館", true),
            ("ja", "这个会议", true),
            ("zh-TW", "台北", false),
            ("zh-TW", "这款防晒霜", true),
            ("zh", "這款防曬霜", true),
            ("en", "安装 Visual Studio Code", true),
            ("en", "How to use 支付宝 in Europe", false),
        ] {
            assert_eq!(pops(text, &[skip]), pop, "只勾 {skip}：{text}");
        }
    }
}
