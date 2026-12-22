//! 字の名前と符号化方式の表（ISO 32000 の付録 D、Adobe Technical Note 5176 の付録 A）

// 名前と Unicode（16 進）。名前の順
static NAMES: &str = "\
    A:41 AE:C6 AEacute:1FC AEmacron:1E2 Aacute:C1 Abreve:102 Acaron:1CD Acircumflex:C2 Adieresis:C4 Adotaccent:226 \
    Agrave:C0 Alpha:391 Amacron:100 Aogonek:104 Aring:C5 Aslash:23A Atilde:C3 B:42 Beta:392 Bslash:243 C:43 Cacute:106 \
    Ccaron:10C Ccedilla:C7 Ccircumflex:108 Cdotaccent:10A Chi:3A7 Cslash:23B D:44 DZ:1F1 DZcaron:1C4 Dcaron:10E \
    Delta:394 Dslash:110 E:45 Eacute:C9 Ebreve:114 Ecaron:11A Ecedilla:228 Ecircumflex:CA Edieresis:CB Edotaccent:116 \
    Egrave:C8 Emacron:112 Eogonek:118 Epsilon:395 Eslash:246 Eta:397 Eth:D0 Euro:20AC F:46 G:47 Gacute:1F4 Gamma:393 \
    Gbreve:11E Gcaron:1E6 Gcedilla:122 Gcircumflex:11C Gdotaccent:120 Gslash:1E4 H:48 H18533:25CF H22073:25A1 \
    Hcaron:21E Hcircumflex:124 Hslash:126 I:49 Iacute:CD Ibreve:12C Icaron:1CF Icircumflex:CE Idieresis:CF \
    Idotaccent:130 Ifraktur:2111 Igrave:CC Imacron:12A Iogonek:12E Iota:399 Islash:197 Itilde:128 J:4A Jcircumflex:134 \
    Jslash:248 K:4B Kappa:39A Kcaron:1E8 Kcedilla:136 L:4C LJ:1C7 Lacute:139 Lambda:39B Lcaron:13D Lcedilla:13B \
    Lslash:141 M:4D Mu:39C N:4E NJ:1CA Nacute:143 Ncaron:147 Ncedilla:145 Ngrave:1F8 Ntilde:D1 Nu:39D O:4F OE:152 \
    OI:1A2 OU:222 Oacute:D3 Obreve:14E Ocaron:1D1 Ocircumflex:D4 Odieresis:D6 Odotaccent:22E Ograve:D2 \
    Ohungarumlaut:150 Omacron:14C Omega:3A9 Omicron:39F Oogonek:1EA Oslash:D8 Otilde:D5 P:50 Phi:3A6 Pi:3A0 Psi:3A8 \
    Q:51 R:52 Racute:154 Rcaron:158 Rcedilla:156 Rfraktur:211C Rho:3A1 Rslash:24C S:53 Sacute:15A Scaron:160 \
    Scedilla:15E Scircumflex:15C Sigma:3A3 T:54 Tau:3A4 Tcaron:164 Tcedilla:162 Theta:398 Thorn:DE Tslash:166 U:55 \
    Uacute:DA Ubreve:16C Ucaron:1D3 Ucircumflex:DB Udieresis:DC Ugrave:D9 Uhungarumlaut:170 Umacron:16A Uogonek:172 \
    Upsilon:3A5 Upsilon1:3D2 Uring:16E Utilde:168 V:56 W:57 Wcircumflex:174 X:58 Xi:39E Y:59 Yacute:DD Ycircumflex:176 \
    Ydieresis:178 Ymacron:232 Yslash:24E Z:5A Zacute:179 Zcaron:17D Zdotaccent:17B Zeta:396 Zslash:1B5 a:61 aacute:E1 \
    abreve:103 acaron:1CE acircumflex:E2 acute:B4 adieresis:E4 adotaccent:227 ae:E6 aeacute:1FD aemacron:1E3 agrave:E0 \
    aleph:2135 alpha:3B1 amacron:101 ampersand:26 angle:2220 angleleft:2329 angleright:232A aogonek:105 \
    approxequal:2248 aring:E5 arrowboth:2194 arrowdblboth:21D4 arrowdbldown:21D3 arrowdblleft:21D0 arrowdblright:21D2 \
    arrowdblup:21D1 arrowdown:2193 arrowhorizex:F8E7 arrowleft:2190 arrowright:2192 arrowup:2191 arrowvertex:F8E6 \
    asciicircum:5E asciitilde:7E asterisk:2A asteriskmath:2217 at:40 atilde:E3 b:62 backslash:5C bar:7C beta:3B2 \
    braceex:F8F4 braceleft:7B braceleftbt:F8F3 braceleftmid:F8F2 bracelefttp:F8F1 braceright:7D bracerightbt:F8FE \
    bracerightmid:F8FD bracerighttp:F8FC bracketleft:5B bracketleftbt:F8F0 bracketleftex:F8EF bracketlefttp:F8EE \
    bracketright:5D bracketrightbt:F8FB bracketrightex:F8FA bracketrighttp:F8F9 breve:2D8 brokenbar:A6 bslash:180 \
    bullet:2022 c:63 cacute:107 caron:2C7 carriagereturn:21B5 ccaron:10D ccedilla:E7 ccircumflex:109 cdotaccent:10B \
    cedilla:B8 cent:A2 checkmark:2713 chi:3C7 circle:25CB circlemultiply:2297 circleplus:2295 circumflex:2C6 club:2663 \
    colon:3A comma:2C congruent:2245 copyright:A9 copyrightsans:A9 copyrightserif:A9 cslash:23C currency:A4 d:64 \
    dagger:2020 daggerdbl:2021 dcaron:10F degree:B0 delta:3B4 diamond:2666 dieresis:A8 divide:F7 dollar:24 \
    dotaccent:2D9 dotlessi:131 dotlessj:F6BE dotmath:22C5 dslash:111 dz:1F3 dzcaron:1C6 e:65 eacute:E9 ebreve:115 \
    ecaron:11B ecedilla:229 ecircumflex:EA edieresis:EB edotaccent:117 egrave:E8 eight:38 element:2208 ellipsis:2026 \
    emacron:113 emdash:2014 emptyset:2205 endash:2013 eogonek:119 epsilon:3B5 equal:3D equivalence:2261 eslash:247 \
    eta:3B7 eth:F0 exclam:21 exclamdown:A1 existential:2203 f:66 ff:FB00 ffi:FB03 ffl:FB04 fi:FB01 filledbox:25A0 \
    five:35 fl:FB02 florin:192 four:34 fraction:2044 g:67 gacute:1F5 gamma:3B3 gbreve:11F gcaron:1E7 gcedilla:123 \
    gcircumflex:11D gdotaccent:121 germandbls:DF gradient:2207 grave:60 greater:3E greaterequal:2265 gslash:1E5 \
    guillemotleft:AB guillemotright:BB guilsinglleft:2039 guilsinglright:203A h:68 hcaron:21F hcircumflex:125 \
    heart:2665 hslash:127 hungarumlaut:2DD hv:195 hyphen:2D i:69 iacute:ED ibreve:12D icaron:1D0 icircumflex:EE \
    idieresis:EF igrave:EC imacron:12B infinity:221E integral:222B integralbt:2321 integralex:F8F5 integraltp:2320 \
    intersection:2229 iogonek:12F iota:3B9 itilde:129 j:6A jcaron:1F0 jcircumflex:135 jslash:249 k:6B kappa:3BA \
    kcaron:1E9 kcedilla:137 l:6C lacute:13A lambda:3BB lcaron:13E lcedilla:13C less:3C lessequal:2264 lj:1C9 \
    logicaland:2227 logicalnot:AC logicalor:2228 lozenge:25CA lslash:142 m:6D macron:AF middot:B7 minus:2212 \
    minute:2032 mu:B5 multiply:D7 n:6E nacute:144 nbspace:A0 ncaron:148 ncedilla:146 ngrave:1F9 nine:39 nj:1CC \
    notelement:2209 notequal:2260 notsubset:2284 ntilde:F1 nu:3BD numbersign:23 o:6F oacute:F3 obreve:14F ocaron:1D2 \
    ocircumflex:F4 odieresis:F6 odotaccent:22F oe:153 ogonek:2DB ograve:F2 ohungarumlaut:151 oi:1A3 omacron:14D \
    omega:3C9 omega1:3D6 omicron:3BF one:31 onehalf:BD onequarter:BC onesuperior:B9 oogonek:1EB openbullet:25E6 \
    ordfeminine:AA ordmasculine:BA oslash:F8 otilde:F5 ou:223 p:70 paragraph:B6 parenleft:28 parenleftbt:F8ED \
    parenleftex:F8EC parenlefttp:F8EB parenright:29 parenrightbt:F8F8 parenrightex:F8F7 parenrighttp:F8F6 \
    partialdiff:2202 percent:25 period:2E periodcentered:B7 perpendicular:22A5 perthousand:2030 phi:3C6 phi1:3D5 \
    pi:3C0 plus:2B plusminus:B1 product:220F propersubset:2282 propersuperset:2283 proportional:221D psi:3C8 q:71 \
    question:3F questiondown:BF quotedbl:22 quotedblbase:201E quotedblleft:201C quotedblright:201D quoteleft:2018 \
    quoteright:2019 quotesinglbase:201A quotesingle:27 r:72 racute:155 radical:221A radicalex:F8E5 rcaron:159 \
    rcedilla:157 reflexsubset:2286 reflexsuperset:2287 registered:AE registersans:AE registerserif:AE rho:3C1 ring:2DA \
    rslash:24D s:73 sacute:15B scaron:161 scedilla:15F scircumflex:15D second:2033 section:A7 semicolon:3B seven:37 \
    sfthyphen:AD sigma:3C3 sigma1:3C2 similar:223C six:36 slash:2F space:20 spade:2660 sterling:A3 suchthat:220B \
    summation:2211 t:74 tau:3C4 tcaron:165 tcedilla:163 therefore:2234 theta:3B8 theta1:3D1 thorn:FE three:33 \
    threequarters:BE threesuperior:B3 tilde:2DC trademark:2122 trademarksans:2122 trademarkserif:2122 triagdn:25BC \
    triaglf:25C4 triagrt:25BA triagup:25B2 tslash:167 two:32 twosuperior:B2 u:75 uacute:FA ubreve:16D ucaron:1D4 \
    ucircumflex:FB udieresis:FC ugrave:F9 uhungarumlaut:171 umacron:16B underscore:5F union:222A universal:2200 \
    uogonek:173 upsilon:3C5 uring:16F utilde:169 v:76 w:77 wcircumflex:175 weierstrass:2118 x:78 xi:3BE y:79 yacute:FD \
    ycircumflex:177 ydieresis:FF yen:A5 ymacron:233 yslash:24F z:7A zacute:17A zcaron:17E zdotaccent:17C zero:30 \
    zeta:3B6 zslash:1B6";

// CFF の標準の文字列。番号の順
static STRINGS: &str = "\
    .notdef space exclam quotedbl numbersign dollar percent ampersand quoteright parenleft parenright asterisk plus \
    comma hyphen period slash zero one two three four five six seven eight nine colon semicolon less equal greater \
    question at A B C D E F G H I J K L M N O P Q R S T U V W X Y Z bracketleft backslash bracketright asciicircum \
    underscore quoteleft a b c d e f g h i j k l m n o p q r s t u v w x y z braceleft bar braceright asciitilde \
    exclamdown cent sterling fraction yen florin section currency quotesingle quotedblleft guillemotleft guilsinglleft \
    guilsinglright fi fl endash dagger daggerdbl periodcentered paragraph bullet quotesinglbase quotedblbase \
    quotedblright guillemotright ellipsis perthousand questiondown grave acute circumflex tilde macron breve dotaccent \
    dieresis ring cedilla hungarumlaut ogonek caron emdash AE ordfeminine Lslash Oslash OE ordmasculine ae dotlessi \
    lslash oslash oe germandbls onesuperior logicalnot mu trademark Eth onehalf plusminus Thorn onequarter divide \
    brokenbar degree thorn threequarters twosuperior registered minus eth multiply threesuperior copyright Aacute \
    Acircumflex Adieresis Agrave Aring Atilde Ccedilla Eacute Ecircumflex Edieresis Egrave Iacute Icircumflex \
    Idieresis Igrave Ntilde Oacute Ocircumflex Odieresis Ograve Otilde Scaron Uacute Ucircumflex Udieresis Ugrave \
    Yacute Ydieresis Zcaron aacute acircumflex adieresis agrave aring atilde ccedilla eacute ecircumflex edieresis \
    egrave iacute icircumflex idieresis igrave ntilde oacute ocircumflex odieresis ograve otilde scaron uacute \
    ucircumflex udieresis ugrave yacute ydieresis zcaron exclamsmall Hungarumlautsmall dollaroldstyle dollarsuperior \
    ampersandsmall Acutesmall parenleftsuperior parenrightsuperior twodotenleader onedotenleader zerooldstyle \
    oneoldstyle twooldstyle threeoldstyle fouroldstyle fiveoldstyle sixoldstyle sevenoldstyle eightoldstyle \
    nineoldstyle commasuperior threequartersemdash periodsuperior questionsmall asuperior bsuperior centsuperior \
    dsuperior esuperior isuperior lsuperior msuperior nsuperior osuperior rsuperior ssuperior tsuperior ff ffi ffl \
    parenleftinferior parenrightinferior Circumflexsmall hyphensuperior Gravesmall Asmall Bsmall Csmall Dsmall Esmall \
    Fsmall Gsmall Hsmall Ismall Jsmall Ksmall Lsmall Msmall Nsmall Osmall Psmall Qsmall Rsmall Ssmall Tsmall Usmall \
    Vsmall Wsmall Xsmall Ysmall Zsmall colonmonetary onefitted rupiah Tildesmall exclamdownsmall centoldstyle \
    Lslashsmall Scaronsmall Zcaronsmall Dieresissmall Brevesmall Caronsmall Dotaccentsmall Macronsmall figuredash \
    hypheninferior Ogoneksmall Ringsmall Cedillasmall questiondownsmall oneeighth threeeighths fiveeighths \
    seveneighths onethird twothirds zerosuperior foursuperior fivesuperior sixsuperior sevensuperior eightsuperior \
    ninesuperior zeroinferior oneinferior twoinferior threeinferior fourinferior fiveinferior sixinferior \
    seveninferior eightinferior nineinferior centinferior dollarinferior periodinferior commainferior Agravesmall \
    Aacutesmall Acircumflexsmall Atildesmall Adieresissmall Aringsmall AEsmall Ccedillasmall Egravesmall Eacutesmall \
    Ecircumflexsmall Edieresissmall Igravesmall Iacutesmall Icircumflexsmall Idieresissmall Ethsmall Ntildesmall \
    Ogravesmall Oacutesmall Ocircumflexsmall Otildesmall Odieresissmall OEsmall Oslashsmall Ugravesmall Uacutesmall \
    Ucircumflexsmall Udieresissmall Yacutesmall Thornsmall Ydieresissmall 001.000 001.001 001.002 001.003 Black Bold \
    Book Light Medium Regular Roman Semibold";

// StandardEncoding。(最初の符号, 最初の文字列の番号, 数)
static STANDARD: [(u8, u16, u8); 14] = [
    (32, 1, 95),
    (161, 96, 15),
    (177, 111, 4),
    (182, 115, 8),
    (191, 123, 1),
    (193, 124, 8),
    (202, 132, 2),
    (205, 134, 4),
    (225, 138, 1),
    (227, 139, 1),
    (232, 140, 4),
    (241, 144, 1),
    (245, 145, 1),
    (248, 146, 4),
];

// 0x80 からの字
static MAC_ROMAN: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»…\u{a0}ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄¤‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{f8ff}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
static WIN_ANSI: &str = "€•‚ƒ„…†‡ˆ‰Š‹Œ•Ž••‘’“”•–—˜™š›œ•žŸ"; // 0x9F まで。後は Latin-1 と同じ

// Symbol。0x20・0xA0・0xF1 からの字
static SYMBOL: [(u8, &str); 3] = [
    (0x20, " !∀#∃%&∋()∗+,−./0123456789:;<=>?≅ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟΠΘΡΣΤΥςΩΞΨΖ[∴]⊥_\u{f8e5}αβχδεφγηιϕκλµνοπθρστυϖωξψζ{|}∼"),
    (
        0xA0,
        "€ϒ′≤⁄∞ƒ♣♦♥♠↔←↑→↓°±″≥×∝∂•÷≠≡≈…\u{f8e6}\u{f8e7}↵ℵℑℜ℘⊗⊕∅∩∪⊃⊇⊄⊂⊆∈∉∠∇®©™∏√⋅¬∧∨⇔⇐⇑⇒⇓◊〈®©™∑\u{f8eb}\u{f8ec}\u{f8ed}\u{f8ee}\u{f8ef}\u{f8f0}\u{f8f1}\u{f8f2}\u{f8f3}\u{f8f4}",
    ),
    (0xF1, "〉∫⌠\u{f8f5}⌡\u{f8f6}\u{f8f7}\u{f8f8}\u{f8f9}\u{f8fa}\u{f8fb}\u{f8fc}\u{f8fd}\u{f8fe}"),
];

#[derive(Clone, Copy, PartialEq)]
pub enum Base {
    Standard,
    WinAnsi,
    MacRoman,
    Symbol,
    Dingbats,
}

/// 名前から Unicode を引く。「uni3042」「u1F600」「a.alt」も読む
pub fn unicode(name: &str) -> Option<char> {
    let entry = NAMES.split(' ').filter_map(|entry| entry.split_once(':')).find(|(n, _)| *n == name);
    if let Some((_, code)) = entry {
        return char::from_u32(u32::from_str_radix(code, 16).ok()?);
    }
    if let Some((stem, _)) = name.split_once('.').filter(|(stem, _)| !stem.is_empty()) {
        return unicode(stem);
    }
    let digits = match name.strip_prefix("uni") {
        Some(rest) => rest.get(..4)?,
        None => name.strip_prefix('u').filter(|rest| (4..=6).contains(&rest.len()))?,
    };
    char::from_u32(u32::from_str_radix(digits, 16).ok()?)
}

/// CFF の標準の文字列
pub fn strings() -> impl Iterator<Item = &'static str> {
    STRINGS.split(' ')
}

pub fn standard_name(code: u8) -> Option<&'static str> {
    let &(first, id, _) = STANDARD.iter().find(|(first, _, n)| code >= *first && code - first < *n)?;
    strings().nth(usize::from(id) + usize::from(code - first))
}

/// 符号の字
pub fn char_at(base: Base, code: u8) -> Option<char> {
    let c = match (base, code) {
        (Base::Standard, _) => return standard_name(code).and_then(unicode),
        (Base::Symbol, _) => {
            let (first, text) = SYMBOL.iter().rev().find(|(first, _)| code >= *first)?;
            return text.chars().nth(usize::from(code - first));
        }
        (Base::Dingbats, _) => match code {
            0x80..=0x8D => return char::from_u32(0x2768 + u32::from(code - 0x80)),
            0xA8 => '♣',
            0xA9 => '♦',
            0xAA => '♥',
            0xAB => '♠',
            0x20 => ' ',
            0x25 => '\u{260E}',
            0x2A => '\u{261B}',
            0x2B => '\u{261E}',
            0x48 => '★',
            0x6C => '●',
            0x6E => '■',
            0x73 => '▲',
            0x74 => '▼',
            0x75 => '◆',
            0x77 => '\u{25D7}',
            0xAC..=0xB5 => return char::from_u32(0x2460 + u32::from(code - 0xAC)),
            0xD5 => '→',
            0xD6 => '↔',
            0xD7 => '↕',
            0x21..=0x7E => return char::from_u32(0x2700 + u32::from(code) - 0x20),
            0xA1.. => return char::from_u32(0x2700 + u32::from(code) - 0x40),
            _ => return None,
        },
        (_, 0x20..=0x7E) => char::from(code),
        (Base::MacRoman, 0x80..) => return MAC_ROMAN.chars().nth(usize::from(code) - 0x80),
        (_, 0x80..=0x9F) => return WIN_ANSI.chars().nth(usize::from(code) - 0x80),
        (_, 0xA0) => ' ',
        (_, 0xAD) => '-',
        (_, 0xA1..) => char::from(code),
        _ => return None,
    };
    Some(c)
}

/// 字の名前（Type 1 の字を引くため）。同じ字にいくつかあることがある
pub fn names_of(c: char) -> impl Iterator<Item = &'static str> {
    let entries = NAMES.split(' ').filter_map(|entry| entry.split_once(':'));
    entries.filter(move |(_, code)| u32::from_str_radix(code, 16) == Ok(c as u32)).map(|(name, _)| name)
}
