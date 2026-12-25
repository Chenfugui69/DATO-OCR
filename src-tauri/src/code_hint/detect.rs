//! 一个文本框是不是等着填验证码：看它的名字（网页里的 id、class）、写在它旁边的字、网页标题。
//! 纯函数，两个平台共用。
//!
//! 只凭这些猜，猜不准，所以分三档：说得越明白，后面敢做的事越多（见 `rules`）。认错的代价不一样 ——
//! 该弹没弹，用户自己去复制一下；在搜索框、优惠码、信用卡安全码旁边弹出来，用户会觉得它乱来，
//! 所以有一点像别的东西就否决。
//!
//! 这里的中文是拿来比对网页内容的词，不是界面文案（`scripts/backend-strings.mjs` 跳过这个文件）。

/// 有多像
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// 不是，或者看不出来
    No,
    /// 可能是：只写着「Code」、六个小方格里的一个
    Maybe,
    /// 要填验证码
    Code,
    /// 明说了要两步验证（验证器里的码）
    TwoFactor,
}

/// 判断用的线索
#[derive(Default)]
pub struct Clues<'a> {
    /// 网页里的 id、class，原生程序的控件标识
    pub ids: &'a [String],
    /// 标签、占位文字、说明
    pub texts: &'a [String],
    /// 窗口标题
    pub title: &'a str,
    /// 宽、高（逻辑像素）
    pub size: (f64, f64),
    /// 它和旁边几个同样大小的小框排成一排，一共几个
    pub row: usize,
}

/// 一排几个小格子才算验证码（日期是三格，信用卡号是四格但每格宽得多，见 [`is_cell`]）
pub const ROW: std::ops::RangeInclusive<usize> = 4..=8;
/// 比这高的是写一段话的地方
const MAX_HEIGHT: f64 = 80.0;
/// 比这长的是一整句说明，不拿它来否决：「我们把验证码发到了……，不要把密码告诉别人」
const LABEL_CHARS: usize = 40;

/// 像不像"一格填一个数字"的那种小框：不大，差不多是方的
pub fn is_cell((w, h): (f64, f64)) -> bool {
    (24.0..=84.0).contains(&w) && (24.0..=84.0).contains(&h) && w / h < 1.6 && h / w < 1.9
}

pub fn judge(clues: &Clues) -> Verdict {
    if clues.size.1 > MAX_HEIGHT && clues.row == 0 && !is_cell(clues.size) {
        return Verdict::No;
    }
    let ids: Vec<Id> = clues.ids.iter().map(|id| Id::new(id)).collect();
    let texts: Vec<String> = clues.texts.iter().map(|t| tidy(t)).filter(|t| !t.is_empty()).collect();
    if ids.iter().any(Id::vetoed) || texts.iter().any(|t| vetoed(t)) {
        return Verdict::No;
    }
    let named = ids.iter().map(Id::verdict).max().unwrap_or(Verdict::No);
    // 手机号、邮箱那一格的说明里常写着「我们会发送验证码」：标签明写了是别的，就不看说明
    if named < Verdict::Code && texts.iter().any(|t| is_other_label(t)) {
        return Verdict::No;
    }
    let mut said = texts.iter().map(|t| verdict_of(t)).max().unwrap_or(Verdict::No);
    // 「Code」「Enter code」光看字说不准，但这一页是登录、验证身份的，就是它了
    if said == Verdict::Maybe && any_of(&tidy(clues.title), SIGN_IN_TEXT) {
        said = Verdict::Code;
    }
    let mut found = named.max(said);
    if ROW.contains(&clues.row) && is_cell(clues.size) {
        found = found.max(Verdict::Code);
    } else if found == Verdict::No && is_cell(clues.size) {
        found = Verdict::Maybe;
    }
    // 标题只能把已经有点像的往上提，不能凭它把一个用户名框当成验证码框
    if found >= Verdict::Maybe {
        found = found.max(verdict_of(&tidy(clues.title)).max(Verdict::Maybe));
    }
    found
}

/// 从窗口标题看，这一页值不值得去问有没有验证码框：浏览器要先打开一个会拖慢网页的开关才问得到
/// （见 `platform::fields::open_tree`），平时浏览不能开着。`services` 是存着的两步验证的服务名
pub fn worth_asking<'a>(title: &str, services: impl IntoIterator<Item = &'a str>) -> bool {
    let title = tidy(title);
    if title.is_empty() {
        return false;
    }
    let says = |list: &[&str]| list.iter().any(|w| says(&title, w));
    if says(TWO_FACTOR_TEXT) || says(CODE_TEXT) || says(MAYBE_TEXT) || says(SIGN_IN_TEXT) {
        return true;
    }
    services.into_iter().map(tidy).any(|name| {
        /// 除了名字还有这么多字的，是网站里的某一篇内容，不是登录那几步
        const REST: usize = 14;
        let (chars, all) = (name.chars().count(), title.chars().count());
        // 一两个字母的名字（X）在哪个标题里都可能碰上
        let long_enough = if name.is_ascii() { chars >= 3 } else { chars >= 2 };
        long_enough && all <= chars + REST && self::says(&title, &name)
    })
}

// ───────────────────────── 名字（id、class）─────────────────────────

/// 一个 id / class：按 `-`、`_` 和大小写切成的词，和连在一起的写法
struct Id {
    words: Vec<String>,
    joined: String,
}

impl Id {
    fn new(id: &str) -> Self {
        let mut words = vec![String::new()];
        let mut after_lower = false;
        for c in id.chars() {
            if !c.is_ascii_alphanumeric() {
                words.push(String::new());
                after_lower = false;
                continue;
            }
            if c.is_ascii_uppercase() && after_lower {
                words.push(String::new());
            }
            after_lower = c.is_ascii_lowercase();
            if let Some(word) = words.last_mut() {
                word.push(c.to_ascii_lowercase());
            }
        }
        words.retain(|w| !w.is_empty());
        let joined = words.concat();
        // `otp1`、`code-2` 这种编了号的
        for w in &mut words {
            let bare = w.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            if bare > 0 {
                w.truncate(bare);
            }
        }
        Self { words, joined }
    }

    fn has(&self, words: &[&str], joined: &[&str]) -> bool {
        self.words.iter().any(|w| words.contains(&w.as_str())) || joined.iter().any(|j| self.joined.contains(j))
    }

    fn verdict(&self) -> Verdict {
        if self.has(TWO_FACTOR_WORDS, TWO_FACTOR_IDS) {
            Verdict::TwoFactor
        } else if self.has(CODE_WORDS, CODE_IDS) {
            Verdict::Code
        } else if self.has(MAYBE_WORDS, MAYBE_IDS) {
            Verdict::Maybe
        } else {
            Verdict::No
        }
    }

    fn vetoed(&self) -> bool {
        if self.has(NOT_WORDS, NOT_IDS) {
            return true;
        }
        self.has(PASSWORD_WORDS, &["password"]) && !self.has(CODE_WORDS, &["onetimepass", "passcode"])
    }
}

/// 整个词一样才算
const TWO_FACTOR_WORDS: &[&str] = &["mfa", "tfa"];
/// 连着写、夹在里面都算
const TWO_FACTOR_IDS: &[&str] = &["totp", "2fa", "twofactor", "twostep", "multifactor", "mfacode", "mfatoken", "authenticator"];
const CODE_WORDS: &[&str] = &["otp", "otc", "passcode", "onetime"];
const CODE_IDS: &[&str] = &[
    "onetimecode",
    "onetimepass",
    "verificationcode",
    "verifycode",
    "confirmationcode",
    "authenticationcode",
    "authcode",
    "smscode",
    "logincode",
    "otpcode",
    "otpinput",
    // `passCode`、`pass-code`：切开来看有个 pass，不能当成密码
    "passcode",
];
const MAYBE_WORDS: &[&str] = &["code", "digit", "vcode", "vercode"];
const MAYBE_IDS: &[&str] = &["securitycode", "checkcode", "validatecode", "approvalscode"];
const NOT_WORDS: &[&str] = &[
    "coupon", "promo", "promotion", "discount", "voucher", "invite", "invitation", "referral", "referrer", "zip", "zipcode",
    "postal", "postcode", "postalcode", "pincode", "cvv", "cvc", "cvn", "csc", "search", "qrcode", "iban",
    "meeting",
];
const NOT_IDS: &[&str] = &[
    "captcha", "countrycode", "areacode", "dialcode", "callingcode", "phonecode", "giftc", "imagecode", "imgcode",
    "picturecode", "piccode", "graphcode", "searchinput", "searchbox", "languagecode", "currencycode", "productcode",
    "cardnumber", "cardcode", "cardcvv", "cardcvc", "couponcode", "promocode", "invitecode", "creditcard", "debitcard",
    "cardverification", "cardsecurity", "kaptcha", "imgvcode", "vcodeimg", "imgverify", "verifyimg",
];
const PASSWORD_WORDS: &[&str] = &["passwd", "pwd", "pass", "pswd"];

// ───────────────────────── 写在旁边的字 ─────────────────────────

fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// `text` 里有没有 `word`。英文两头不能挨着别的字母（`otp` 不能算进 `hotpot`），中日韩文没有这个问题
fn says(text: &str, word: &str) -> bool {
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric());
    let ascii = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    text.match_indices(word).any(|(at, _)| {
        (!ascii(word.chars().next()) || edge(text[..at].chars().next_back()))
            && (!ascii(word.chars().next_back()) || edge(text[at + word.len()..].chars().next()))
    })
}

fn any_of(text: &str, list: &[&str]) -> bool {
    list.iter().any(|w| says(text, w))
}

fn verdict_of(text: &str) -> Verdict {
    if any_of(text, TWO_FACTOR_TEXT) {
        Verdict::TwoFactor
    } else if any_of(text, CODE_TEXT) {
        Verdict::Code
    } else if any_of(text, MAYBE_TEXT) || BARE_TEXT.contains(&text.trim_end_matches([':', '：', '*', ' '])) || is_pattern(text) {
        Verdict::Maybe
    } else {
        Verdict::No
    }
}

fn vetoed(text: &str) -> bool {
    if text.chars().count() > LABEL_CHARS {
        return false;
    }
    any_of(text, NOT_TEXT) || (any_of(text, PASSWORD_TEXT) && !any_of(text, CODE_TEXT))
}

/// 整个标签就是「手机号」「Email」这种：问的是别的东西
fn is_other_label(text: &str) -> bool {
    let text = text.trim_end_matches([':', '：', '*', ' ']);
    let text = ["请输入", "請輸入"].iter().find_map(|ask| text.strip_prefix(ask)).unwrap_or(text);
    OTHER_LABELS.contains(&text.trim_start_matches(['您', '你', '的']))
}

/// 占位写成 `XXXXXX`、`000 000`、`123456`、`______` 的
fn is_pattern(text: &str) -> bool {
    let body: Vec<char> = text.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    if (text.starts_with("123456") || text == "123 456") && body.len() <= 8 {
        return true;
    }
    let Some(&first) = body.first() else {
        // 全是短横：------
        return (4..=8).contains(&text.chars().filter(|c| *c == '-').count());
    };
    (4..=8).contains(&body.len()) && matches!(first, 'x' | '0' | '•' | '●' | '*' | '_' | '·') && body.iter().all(|c| *c == first)
}

const TWO_FACTOR_TEXT: &[&str] = &[
    "两步验证", "二步验证", "双重验证", "双重认证", "双因素", "二次验证", "多重验证", "身份验证器", "验证器", "两步驗證", "兩步驗證",
    "兩步驟驗證", "雙重驗證", "雙重認證", "雙因素", "驗證器", "二要素", "2要素", "二段階認証", "2段階認証", "認証アプリ", "認証システム",
    "2단계 인증", "이중 인증", "2차 인증", "인증 앱", "인증 도구", "two-factor", "two factor", "2-factor", "two-step", "two step",
    "2-step", "2 step", "2fa", "totp", "mfa", "multi-factor", "multifactor", "authenticator",
];
const CODE_TEXT: &[&str] = &[
    "验证码", "校验码", "动态码", "动态密码", "动态口令", "一次性密码", "一次性代码", "认证码", "确认码", "短信码", "安全代码", "登录码",
    "驗證碼", "校驗碼", "動態碼", "動態密碼", "一次性密碼", "一次性代碼", "認證碼", "確認碼", "安全代碼", "認証コード", "確認コード",
    "検証コード", "認証番号", "確認番号", "ワンタイム", "인증번호", "인증 번호", "인증코드", "인증 코드", "확인 코드", "일회용",
    "verification code", "authentication code", "confirmation code", "verify code",
    // 光一个 one-time 不算：捐款、付款的「一次性」也这么写
    "one-time code", "one-time password", "one-time passcode", "one-time pin", "one-time verification", "one-time security",
    "one time code", "one time password", "one time passcode", "digit code", "digits code", "login code", "sign-in code", "sign in code", "sms code", "auth code",
    "passcode", "otp",
];
const MAYBE_TEXT: &[&str] = &[
    "security code", "enter code", "enter the code", "enter your code", "access code", "安全码", "安全碼", "输入代码", "輸入代碼",
    "セキュリティコード", "보안 코드", "보안코드",
    "digit 1", "digit 2", "digit 3", "digit 4", "digit 5", "digit 6", "第 1 位", "第1位", "第一位",
];
/// 整个标签只有这一个词
const BARE_TEXT: &[&str] = &["code", "代码", "代碼", "コード", "코드"];
const SIGN_IN_TEXT: &[&str] = &[
    "登录", "登陆", "登入", "登錄", "验证", "驗證", "ログイン", "サインイン", "認証", "로그인", "인증", "sign in", "sign-in", "signin",
    "log in", "log-in", "login", "verify", "verification", "authenticate", "authentication", "security check",
    "check your email", "confirm your identity", "confirm it's you", "confirm it’s you", "本人確認", "본인 확인", "본인확인",
];
/// 整个标签只有这几个字的，是在问手机号、邮箱、用户名
const OTHER_LABELS: &[&str] = &[
    "手机", "手机号", "手机号码", "邮箱", "电子邮箱", "邮箱地址", "手机号/邮箱", "手机号或邮箱", "用户名", "账号", "帐号", "账户",
    "手機", "手機號", "手機號碼", "信箱", "電子郵件", "電子信箱", "使用者名稱", "帳號",
    "メールアドレス", "電話番号", "携帯電話番号", "ユーザー名", "ユーザーid", "ログインid",
    "이메일", "이메일 주소", "전화번호", "휴대폰 번호", "휴대폰번호", "휴대전화 번호", "아이디", "사용자 이름",
    "email", "e-mail", "email address", "your email", "phone", "phone number", "mobile", "mobile number", "mobile phone number",
    "username", "user name", "user id", "username or email", "username or email address", "email or username", "email or phone",
    "email or phone number", "phone number or email",
];
const NOT_TEXT: &[&str] = &[
    "图形", "图片", "图像", "图中", "右图", "左图", "上图", "下图", "看不清", "圖形", "圖片", "圖像", "圖中", "右圖", "左圖", "captcha",
    "image", "picture", "자동입력 방지", "자동 입력 방지", "보안문자", "会议", "會議", "meeting", "邀请码", "邀請碼", "优惠", "優惠", "兑换", "兌換",
    "折扣", "推荐码", "推薦碼", "礼品", "禮品", "取件码", "提货码", "邮编", "邮政编码", "郵遞區號", "郵便番号", "우편번호", "信用卡",
    "银行卡", "銀行卡", "卡片背面", "搜索", "搜尋", "検索", "검색", "区号", "區號", "国家", "國家", "招待コード", "クーポン", "割引",
    "초대", "쿠폰", "画像", "search", "zip", "postal", "postcode", "cvv", "cvc", "cvn", "csc", "card", "coupon", "promo",
    "promotion", "discount", "voucher", "gift", "invite", "invitation", "referral", "country", "area code",
];
const PASSWORD_TEXT: &[&str] = &["密码", "密碼", "パスワード", "비밀번호", "password", "passphrase"];

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: (f64, f64) = (280.0, 40.0);

    fn look(ids: &[&str], texts: &[&str], title: &str) -> Verdict {
        let own = |l: &[&str]| l.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        judge(&Clues { ids: &own(ids), texts: &own(texts), title, size: WIDE, row: 0 })
    }

    /// 常见网站上真的 id、标签、占位文字
    #[test]
    fn knows_the_fields_of_common_sites() {
        use Verdict::*;
        for (site, ids, texts, title, want) in [
            ("github", &["app_totp", "form-control"][..], &["Authentication code", "XXXXXX"][..], "Two-factor authentication · GitHub", TwoFactor),
            ("google", &["totpPin"], &["Enter code"], "Google Accounts", TwoFactor),
            ("microsoft", &["idTxtBx_SAOTCC_OTC"], &["Code"], "Sign in to your account", Code),
            ("amazon", &["auth-mfa-otpcode"], &["Enter OTP:"], "Two-Step Verification", TwoFactor),
            ("aws", &["mfaCode"], &["MFA code"], "Amazon Web Services Sign-In", TwoFactor),
            ("facebook", &["approvals_code"], &["Code"], "Facebook", Maybe),
            ("discord", &[], &["6-digit authentication code"], "Discord", Code),
            ("npm", &["login_otp"], &["One-Time Password"], "npm", Code),
            ("cloudflare", &["twofactor_token"], &["Authenticator App Code"], "", TwoFactor),
            ("reddit", &["one-time-code"], &["Verification code"], "", Code),
            ("淘宝", &["fm-smscode"], &["请输入验证码"], "淘宝网 - 登录", Code),
            ("支付宝", &["J-input-checkcode"], &["6位数字"], "短信校验码", Code),
            ("微信", &[], &["短信验证码"], "", Code),
            ("招行", &["pwdSms"], &["动态密码"], "", No),
            ("银行", &["sms_input"], &["请输入动态密码"], "", Code),
            ("yahoo jp", &["code"], &["確認コード"], "", Code),
            ("naver", &["authNum"], &["인증번호 입력"], "", Code),
            ("twitter", &[], &["Enter code"], "X", Maybe),
            ("grid", &["digit-1"], &["Digit 1"], "", Maybe),
            ("steam", &[], &["Steam 令牌验证码"], "登录 Steam", Code),
        ] {
            assert_eq!(look(ids, texts, title), want, "{site}");
        }
    }

    #[test]
    fn leaves_other_fields_alone() {
        for (what, ids, texts) in [
            ("图形验证码", &["verifycode"][..], &["图形验证码"][..]),
            ("captcha", &["captcha_code"], &["验证码"]),
            ("图片", &["imgCode"], &["请输入验证码"]),
            ("CVV", &["cardCvv"], &["安全码"]),
            ("security code of a card", &["cc-csc"], &["Security code"]),
            ("card", &["x"], &["Card security code"]),
            ("邀请码", &["code"], &["邀请码（选填）"]),
            ("promo", &["promo-code"], &["Enter code"]),
            ("优惠码", &["code"], &["输入优惠码"]),
            ("邮编", &["zipcode"], &["邮政编码"]),
            ("zip", &[], &["ZIP code"]),
            ("国家代码", &["country-code"], &["+86"]),
            ("搜索", &["search-input"], &["搜索验证码相关的问题"]),
            ("密码", &["password"], &["请输入登录密码"]),
            ("password", &["login_field_pwd"], &["Password"]),
            ("用户名", &["login_field"], &["用户名或邮箱"]),
            ("姓名", &["name"], &["姓名"]),
            ("hotpot", &["hotpot"], &["Hotpot order"]),
            ("二维码", &["qrcode"], &["Code"]),
        ] {
            assert_eq!(look(ids, texts, "登录 - 两步验证"), Verdict::No, "{what}");
        }
    }

    /// 又一批：同一个词在不同的页面上意思不一样
    #[test]
    fn the_page_and_the_label_settle_vague_words() {
        use Verdict::*;
        for (site, ids, texts, title, want) in [
            ("gitlab", &["user_otp_attempt", "gl-form-input"][..], &["Enter verification code"][..], "Two-Factor Authentication · GitLab", TwoFactor),
            ("atlassian", &["two-step-verification-otp-code-input"], &["6-digit verification code"], "Log in", TwoFactor),
            ("apple", &["char0", "form-security-code-input"], &["Enter verification code. Digit 1"], "Sign In - Apple", Code),
            ("google sms", &["idvPin", "whsOnd"], &["Enter code"], "Sign in - Google Accounts", Code),
            ("okta", &["input61"], &["Enter code"], "Acme - Sign In", Code),
            ("okta 旧版", &["passCode"], &["Enter Code"], "Acme - Sign In", Code),
            ("rsa", &["pass-code"], &["Passcode"], "", Code),
            ("linkedin", &["input__phone_verification_pin"], &["Please enter the code here"], "Security Verification | LinkedIn", Code),
            ("ebay", &["securityCode"], &["Security code"], "Sign in or Register | eBay", Code),
            ("登录页外面的 security code 可能是信用卡的", &["securityCode"], &["Security code"], "Checkout", Maybe),
            ("telegram", &["sign-in-code"], &["Code"], "Telegram Web", Maybe),
            ("dropbox", &["text-input-1"], &["6-digit code"], "Dropbox", Code),
            ("login.gov", &["code"], &["One-time code"], "", Code),
            ("腾讯云", &["tea-input"], &["请输入虚拟 MFA 设备 6 位校验码"], "", TwoFactor),
            ("提到手机号的验证码框", &["code"], &["请输入手机号 138****1234 收到的验证码"], "", Code),
            ("标签写手机、名字是短信码", &["smsCode"], &["手机号"], "", Code),
            ("rakuten", &["pin_code_input"], &["ワンタイムパスワード"], "ログイン", Code),
            ("line", &[], &["セキュリティコード"], "ログイン", Code),
            ("kakao", &["passcode--1"], &["인증번호를 입력하세요"], "카카오계정", Code),
            ("手机号", &["phone"], &["手机号", "未注册的手机号验证后自动登录，我们会发送验证码"], "登录", No),
            ("请输入您的手机号", &["mobile"], &["请输入您的手机号", "验证码将发送到该手机"], "登录", No),
            ("email", &["email"], &["Email", "We'll email you a verification code"], "Sign in", No),
            ("username", &["username"], &["Username or email", "Use a passkey or one-time code instead"], "Sign in", No),
            ("kaptcha", &["kaptcha"], &["验证码"], "登录", No),
            ("imgVcode", &["imgVcode"], &["验证码"], "登录", No),
            ("图片上的", &["code"], &["请输入图片上的验证码"], "登录", No),
            ("右图", &["vcode"], &["请输入右图所示验证码"], "登录", No),
            ("in the image", &["code"], &["Enter the code shown in the image"], "Sign in", No),
            ("zoom", &["input-for-code"], &["Meeting Passcode"], "Join Meeting - Zoom", No),
            ("腾讯会议", &["meeting-code"], &["会议号"], "加入会议", No),
            ("捐款", &["amount"], &["One-time"], "Donate", No),
            ("amazon 的信用卡", &["addCreditCardVerificationNumber"], &["Security code"], "Checkout", No),
            ("公司代码", &["companyInput"], &["Company Code"], "ADP - Sign In", No),
            ("google meet", &["i3"], &["Enter a code or link"], "Google Meet", No),
            ("运单号", &["waybill"], &["请输入运单号"], "快递查询", No),
            ("身份证", &["id_card"], &["请输入登录账号绑定的证件号后4位"], "登录", No),
            ("地址栏", &[], &["地址和搜索栏"], "登录", No),
            ("评论", &["comment-input"], &["说点什么"], "两步验证怎么开", No),
        ] {
            assert_eq!(look(ids, texts, title), want, "{site}");
        }
    }

    /// 长长的一句说明里提到"密码""卡"不算
    #[test]
    fn a_long_hint_does_not_veto() {
        let hint = "We sent a code to the phone number ending in 21. Never share this code or your password with anyone.";
        assert_eq!(look(&["otp"], &["Enter the code", hint], ""), Verdict::Code);
    }

    #[test]
    fn a_row_of_cells_is_a_code() {
        let look = |size, row, texts: &[&str]| {
            let texts: Vec<String> = texts.iter().map(|s| (*s).to_string()).collect();
            judge(&Clues { texts: &texts, size, row, ..Default::default() })
        };
        assert_eq!(look((48.0, 56.0), 6, &[]), Verdict::Code);
        assert_eq!(look((48.0, 56.0), 0, &[]), Verdict::Maybe);
        // 日期、电话分三段
        assert_eq!(look((48.0, 40.0), 3, &[]), Verdict::Maybe);
        // 信用卡号四段，每段宽
        assert_eq!(look((92.0, 40.0), 4, &[]), Verdict::No);
        assert_eq!(look((48.0, 56.0), 6, &["邀请码"]), Verdict::No);
        // 写一段话的地方
        assert_eq!(look((400.0, 160.0), 0, &["验证码"]), Verdict::No);
    }

    #[test]
    fn placeholders_drawn_as_blanks() {
        for yes in ["XXXXXX", "000000", "000 000", "123456", "------", "______", "••••••", "123 456"] {
            assert!(is_pattern(&tidy(yes)), "{yes}");
        }
        for no in ["", "x", "000", "00000000000", "abc", "138 0013 8000", "123456789"] {
            assert!(!is_pattern(&tidy(no)), "{no}");
        }
    }

    /// 标题只能往上提，不能凭标题认定
    #[test]
    fn the_title_only_adds_to_a_hint() {
        assert_eq!(look(&["user"], &["Email"], "Two-factor authentication"), Verdict::No);
        assert_eq!(look(&[], &["Code"], "Two-factor authentication"), Verdict::TwoFactor);
        assert_eq!(look(&[], &["Code"], "Enter your verification code"), Verdict::Code);
    }

    #[test]
    fn only_some_pages_are_worth_asking() {
        let none: [&str; 0] = [];
        for yes in ["Sign in to GitHub · GitHub", "两步验证 - 某某", "登录", "Verify your identity", "ログイン", "로그인 : 네이버", "Enter your security code", "Check your email"] {
            assert!(worth_asking(yes, none), "{yes}");
        }
        for no in ["", "新闻 - 知乎", "GitHub - tauri-apps/tauri", "Hotpot near me", "Assignment"] {
            assert!(!worth_asking(no, none), "{no}");
        }
        assert!(worth_asking("GitHub", ["GitHub"]));
        assert!(worth_asking("公司内网", ["公司内网"]));
        assert!(worth_asking("Discord | 好友", ["Discord"]));
        // 天天逛的网站，内容页不算：不然存了 GitHub 的人看什么都开着那棵树
        assert!(!worth_asking("tauri-apps/tauri: Build smaller, faster apps · GitHub", ["GitHub"]));
        // 名字太短的不算，不然满屏都是
        assert!(!worth_asking("x 的动态", ["X"]));
    }
}
