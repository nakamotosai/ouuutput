# -*- coding: utf-8 -*-
"""ouuutput ITN —— 把 ASR 吐出的汉字数字改写成阿拉伯数字（保守版）。

设计原则：宁可少改，不可改错。
只有两类语境才动手：
  1) 强格式：日期(年/月/日/号)、时刻(点分/点半)、百分比(百分之X)、金额(元/块钱)；
  2) 数字串后面紧跟明确的量词/单位，且数字串够长（≥2 字或含 十百千万）——
     这样正文里的「一个想法」「三本书」不会被写成「1个想法」，读起来才不像机器人。
歧义词（一点、十分、一下、三天两头、一两年……）一律不动；任何一处解析不出来就整段原样返回。
"""

import re
import sys
import unicodedata

# 「常见英文词」白名单借 textfix 那一份(别抄两遍,两份迟早会漂)。
# 它用来区分「型号/版本」(MP / V / GPT)和「普通英文词」(hello / world):
# 只有前者才跟后面的汉字数字并成阿拉伯数字。
try:
    from textfix import COMMON_WORDS as _COMMON_WORDS, _TLD, _FILE_EXT
except Exception:                       # 拿不到就整条规则不动(宁可少改,不可改错)
    _COMMON_WORDS = set()
    _TLD = _FILE_EXT = set()

_CN_MAP = {
    '零': 0, '〇': 0, '一': 1, '二': 2, '两': 2, '三': 3, '四': 4,
    '五': 5, '六': 6, '七': 7, '八': 8, '九': 9,
}
_SMALL = {'十': 10, '百': 100, '千': 1000}
_BIG = {'万': 10 ** 4, '亿': 10 ** 8}
_UNIT_VAL = {**_SMALL, **_BIG}
# Adjacent nonzero single Han digits ("两三", "三四", "十二三", "两三千") express
# approximate ranges, never positional multi-digit integers ("23", "34", "13", "3000").
_APPROX_ADJ = re.compile(r'[一二两三四五六七八九]{2}')
# Indefinite/approximate prefixes that turn bare unit words into vague quantities:
# - "几" is already blocked unconditionally via _NU_NOT_INDEF / _TECH_LEFT.
# - "数" blocks 十/百/千/万/亿 ("数十个", "数百遍"), except noun-ending "数" compounds
#   ("参数十个", "人数十人", "倒数十分钟").
# - "上/成/近/过/约/破/盈" only form vague bare-unit words with 百/千/万/亿 ("上百遍",
#   "成百上千个", "约百人", "破万次"), never with bare "十" ("完成十次" -> "完成10次").
_INDEF_ANY_UNIT_PREFIXES = frozenset('数')
_INDEF_LARGE_UNIT_PREFIXES = frozenset('上成近过约破盈')
_SHU_NOUN_PREFIXES = frozenset('倒参人次元字页行帧分指倍系函小总')

_N = '零〇一二三四五六七八九'            # 纯数位
_NU = '零〇一二两三四五六七八九十百千万亿'   # 数位 + 单位
_SP = '一二两三四五六七八九十'            # 时刻用(不含 零/〇)
# 逐位读法(验证码/号码/电话)专用的数字集:`幺` 算 1(「幺零零八六」= 10086),
# **不含**「两」(念号码不会说「两」,而「两」在正文里很常见)。
_ND = '零〇一二三四五六七八九幺'
_ND_MAP = dict(_CN_MAP)
_ND_MAP['幺'] = 1

# 「数字串必须从**串首**开始匹配」的守卫(2026-10-31 体检 §3.1)。
# 为什么:量词有上限(`{1,6}` 之类),超长数字在中途放弃后正则**回退到后缀起点**,
# 于是 `两千五百六十七元` 变成 `两1567元`(前半截当普通汉字留了下来)。
# 加了这道守卫,超长的宁可整段不改,也绝不会只转后半截。
_NU_NOT = '(?<![' + _NU + '])'
# Indefinite "几" before ANY Han numeral/unit ("几十遍", "几百遍", "几万遍", "几百元",
# "几百点五") is never a standalone integer; reject splitting off the unit suffix.
_NU_NOT_INDEF = '(?<![' + _NU + '几])'
# 日期/月份原有的「前面不是量词字」守卫,和 `_NU_NOT` 并成一类(两族环视顺序无关)。
_NU_NOT_CTX = '(?<![' + _NU + '个每这那几多数半整上下本])'


def _is_bare_unit_run(s):
    return bool(s) and all(c in _UNIT_VAL for c in s)


def _has_descending_units(s):
    """Detect approximate unit juxtapositions like 百十/千百/万千/亿万/千百万."""
    for a, b in zip(s, s[1:]):
        if a in _UNIT_VAL and b in _UNIT_VAL and _UNIT_VAL[a] >= _UNIT_VAL[b]:
            return True
    return False


def _indef_unit_prefix(text, start, raw):
    """Return True when a bare unit run (十/百/千/万/亿) follows an indefinite prefix."""
    if start <= 0 or not _is_bare_unit_run(raw):
        return False
    prev = text[start - 1]
    if prev in _INDEF_ANY_UNIT_PREFIXES:
        if prev == '数' and start >= 2 and text[start - 2] in _SHU_NOUN_PREFIXES:
            return False
        return True
    if prev in _INDEF_LARGE_UNIT_PREFIXES and raw[0] != '十':
        return True
    return False


def cn2num(s):
    """汉字数字 -> int；解析不了返回 None。支持 万/亿，也支持「二零二五」这种逐位读法。"""
    if not s:
        return None
    if any(c not in _CN_MAP and c not in _SMALL and c not in _BIG for c in s):
        return None
    if not any(c in _SMALL or c in _BIG for c in s):
        return int(''.join(str(_CN_MAP[c]) for c in s))   # 二零二五 -> 2025
    if _APPROX_ADJ.search(s) or _has_descending_units(s):
        return None
    for big, mul in (('亿', _BIG['亿']), ('万', _BIG['万'])):
        if big in s:
            i = s.index(big)
            left, right = s[:i], s[i + 1:]
            l = cn2num(left) if left else 1
            r = cn2num(right) if right else 0
            if l is None or r is None:
                return None
            return l * mul + r
    total = 0
    cur = 0
    for ch in s:
        if ch in _CN_MAP:
            cur = _CN_MAP[ch]
        else:
            u = _SMALL[ch]
            if cur == 0:
                cur = 1          # 「十五」=15 / 「百」=100
            total += cur * u
            cur = 0
    return total + cur


def _digits(s):
    """逐位转数字串(保留前导零):零五 -> '05'。"""
    if not s or any(c not in _CN_MAP for c in s):
        return None
    return ''.join(str(_CN_MAP[c]) for c in s)


def _ndigits(s):
    """逐位读法的数字串:幺也算 1。`幺零零八六` -> '10086'。"""
    if not s or any(c not in _ND_MAP for c in s):
        return None
    return ''.join(str(_ND_MAP[c]) for c in s)


# 这些词整块保护，绝不改写（规则是启发式的，这层兜底挡住最容易翻车的成语/熟语）
_IDIOMS = [
    '三天两头', '一年半载', '一年到头', '一年一度', '三年五载', '一两年', '两三天', '三两天',
    '一个劲', '一个劲儿', '四人帮', '一天到晚', '一日三秋', '一分为二', '三长两短', '三五成群',
    '三番五次', '四面八方', '五湖四海', '十拿九稳', '千钧一发', '一毛不拔', '一落千丈',
    '十年寒窗', '百分百', '千言万语', '一模一样', '一五一十', '乱七八糟', '七上八下',
]


def _protect(t):
    hold = {}
    for i, w in enumerate(_IDIOMS):
        if w in t:
            k = '\x01%d\x02' % i
            hold[k] = w
            t = t.replace(w, k)
    return t, hold


def _restore(t, hold):
    for k, w in hold.items():
        t = t.replace(k, w)
    return t


def _r(pat, build, *, pass_match=False):
    rx = re.compile(pat)

    def f(m):
        out = build(m.groups(), m) if pass_match else build(m.groups())
        return m.group(0) if out is None else out

    return rx, f


def _g(*vals):
    out = []
    for v in vals:
        if v is None or v == '':
            out.append(None)
            continue
        n = cn2num(v)
        if n is None:
            return None
        out.append(str(n))
    return out


# --- 规则体 --------------------------------------------------------------
def _date3(g):
    v = _g(g[0], g[1], g[2])
    return None if v is None else '%s年%s月%s%s' % (v[0], v[1], v[2], g[3])


def _date2(g):
    v = _g(*g)
    return None if v is None else '%s年%s月' % (v[0], v[1])


def _month_day(g, m=None):
    if m is not None and _indef_unit_prefix(m.string, m.start(), g[0]):
        return None
    v = _g(g[0], g[1])
    return None if v is None else '%s月%s%s' % (v[0], v[1], g[2])


def _year(g, m=None):
    if m is not None and _indef_unit_prefix(m.string, m.start(), g[0]):
        return None
    v = _g(*g)
    return None if v is None else '%s年' % v[0]


def _month(g, m=None):
    if m is not None and _indef_unit_prefix(m.string, m.start(), g[0]):
        return None
    v = _g(*g)
    return None if v is None else '%s月' % v[0]


def _minute(s):
    """时刻的分钟:以「零/〇」开头时逐位保留前导零(零五 → '05'),否则按整数解析。"""
    if s[:1] in ('零', '〇'):
        return _digits(s)
    v = _g(s)
    return None if v is None else v[0]


def _hms(g):
    h = _g(g[0])
    if h is None:
        return None
    m = _minute(g[1])
    return None if m is None else '%s点%s分' % (h[0], m)


def _half(g):
    v = _g(g[0])
    return None if v is None else '%s点%s' % (v[0], g[1])


def _hm(g):
    """「X点YY」:YY 含进位单位(十/百/千)⇒ 是时刻,不是小数。

    2026-10-31 体检 §3.2:`一点二十三` 被小数规则只吃掉 `二`,留下 `1.2十三`。
    小数部分只会**逐位**念(`三点一四一五九二六`),不会出现「二十」这种进位读法,
    所以「点」后面带十/百/千的一律走时刻,不带的一律留给小数规则。
    """
    v = _g(g[0], g[1])
    return None if v is None else '%s点%s' % (v[0], v[1])


def _pct(g):
    head = _g(g[0])
    if head is None:
        return None
    if g[1] is None:
        return '%s%%' % head[0]
    tail = _digits(g[1])
    return None if tail is None else '%s.%s%%' % (head[0], tail)


def _decimal(g, m=None):
    if m is not None and _indef_unit_prefix(m.string, m.start(), g[0]):
        return None
    head = _g(g[0])
    if head is None:
        return None
    tail = _digits(g[1])
    return None if tail is None else '%s.%s' % (head[0], tail)


def _money(g, m=None):
    if _APPROX_ADJ.search(g[0]) and not any(c in _SMALL or c in _BIG for c in g[0]):
        return None
    if m is not None and _indef_unit_prefix(m.string, m.start(), g[0]):
        return None
    v = _g(g[0])
    return None if v is None else '%s%s' % (v[0], g[1])


def _unit(g, m=None):
    raw = g[0]
    # 单字「一」「三」+ 量词保持汉字,正文才不别扭(一个/三个/一本书)
    if len(raw) < 2 and not any(c in _SMALL or c in _BIG for c in raw):
        return None
    # 概数「两三秒 / 三四个 / 一两分钟」不含进位单位且相邻两字均为非零个位数字，绝不能并成 23秒 / 34个 / 12分钟
    if _APPROX_ADJ.search(raw) and not any(c in _SMALL or c in _BIG for c in raw):
        return None
    if m is not None and _indef_unit_prefix(m.string, m.start(), raw):
        return None
    v = _g(raw)
    return None if v is None else '%s%s' % (v[0], g[1])


# 「验证码是一二三四五」这类:**前面有明确的号码提示词**才逐位转数字。
# 为什么单独一条:整句都是数字的那条兜底在 `whole_digits()`(整句只有一个数字串);
# 夹在句子中间的只有靠提示词才敢动手 —— 否则「他数了一遍一二三四五」也会被改。
# 顺序讲究:长词排在短词前面(身份证号 先于 身份证、订单号 先于 单号)。
_CUES = ('验证码|校验码|识别码|取件码|激活码|提货码|付款码|密码|口令|'
         '身份证号|身份证|订单号|流水号|单号|编号|号码|工号|学号|卡号|'
         '手机号|电话|座机|车牌号|车牌|房间号|座位号|门牌号|版本号|邮编')


def _after_cue(g):
    """g = (提示词, 中间词或 None, 数字串)。"""
    run = _ndigits(g[2])
    if run is None:
        return None
    return '%s%s%s' % (g[0], g[1] or '', run)


_UNITS = ('个|次|人|岁|米|千米|公里|克|千克|公斤|斤|吨|度|页|行|条|张|件|台|套|本|份|杯|瓶|'
          '层|楼|间|位|名|遍|场|倍|折|小时|分钟|秒')


# --- 型号 / 版本 / 域名 里的「拉丁 + 数字」「点」 ---------------------------------
# 2026-10-31 用户实测三条(原话都在这天的会话日志里):
#   `MP 四` -> `MP四`(要 `MP4`)、`V 二版本` -> 要 `V2版本`、`MP 三` -> 要 `MP3`
#   `AGENTS 点 M D` -> 要 `AGENTS.md`、`S A A A I 点 COM` -> 要 `saaaai.com`
# 判据只有两条,都很窄:
#   1) 「拉丁词(可隔一个空格)+ 1~4 位汉字数字」,**且这个词不是常见英文词**
#      —— 借 textfix 的 `COMMON_WORDS`(与那边「只动白名单」同一条原则)。
#      所以 `MP`/`V`/`GPT` 会转,而 `hello world 一二三` 一个都不动。
#   2) 「点」两边都是 ASCII 字母数字(隔空格也认)-> `.`。
#      `三点五` 走的是上面的小数点规则(left 是汉字),这里不会误伤。
# 数字串后面允许跟的**中文字**(只有这些才认「型号/版本」)。
# 为什么要这份白名单(2026-10-31 全语料回归抓到的假阳性):
#   `跟我们 OMP 一样` 被判成型号 → `OMP1样`,而「一样 / 一下 / 一年」都是常用词。
# 所以判据收紧成:后面要么不是汉字(空格/标点/结尾/ASCII),要么是这几个「版本类」字。
_MODEL_TAIL = '版区代期号系列星档成折层楼届'


def _model_num(g):
    """g = (拉丁词, 空格或 '', 汉字数字串, 数字串后紧跟的一个字符或 '')。"""
    word = g[0]
    sp = g[1] or ''
    digits = g[2]
    tail = g[3] or ''
    if not _COMMON_WORDS:              # 白名单不可用:这条规则整条不动
        return None
    if word.lower() in _COMMON_WORDS:  # 常见英文词 + 空格 + 汉字数字 → 不是型号,不动
        return None
    # 「词 + 空格 + 单个『一』」默认按中文词「一」处理(2026-10-31 体检 §3.4):
    #   `PPT 一` / `方案 A 一` / `ISO 一` / `C 一 班` 曾被并成 `PPT1` / `A1` / `ISO1` / `C1 班`。
    # 唯一的例外是「一」**紧跟版本类字**(`_MODEL_TAIL`)——`V 一版本` 确实是 `V1版本`
    # (历史语料回放里有 36 条),这时仍然是型号。
    # 空格是关键信号:连写的 `PPT一` / `V一版本` 不设这道门槛(写在一起本就当型号看)。
    # 注意 `'' in '版区...'` 在 Python 里是 True(空串是任意串的子串),所以必须显式挡空串。
    if sp and digits == '一' and (not tail or tail not in _MODEL_TAIL):
        return None
    run = _ndigits(digits)
    return None if run is None else '%s%s' % (word, run)



# --- Explicit technical number/letter grammar ---------------------------------
# The native ASR emits Han numerals and spaced Latin spellings (e.g. 三 D,
# 一零八零 P, MP 四). Normalize clearly technical structures in BOTH directions,
# not arbitrary Chinese numbers adjacent to an English word.
_TECH_DIGITS = _NU + '幺0123456789０１２３４５６７８９'
_TECH_DIGIT_TAIL = _ND + '0123456789０１２３４５６７８９'
_TECH_INTEGER = r'[' + _TECH_DIGITS + r']{1,12}'
_TECH_NUMBER = (_TECH_INTEGER + r'(?:[ \t]*[点.．][ \t]*['
                + _TECH_DIGIT_TAIL + r']{1,8})?')
_TECH_LEFT = r'(?<![A-Za-zＡ-Ｚａ-ｚ0-9０-９_@+#.\-' + _NU + r'幺几])'
_TECH_RIGHT = r'(?![A-Za-zＡ-Ｚａ-ｚ0-9０-９_@+#\-' + _NU + r'幺]|[.．][A-Za-zＡ-Ｚａ-ｚ0-9０-９])'
# For a Latin-first token, the number may be followed by normal Han prose.
# Guard the numeral as well, so the engine cannot backtrack into its middle.
_LABEL_CONTEXT = re.compile(r'(?:方案|候选|编号|型号|代码|标签|出口|档位|按键|纸张|版本|任务|镜头|图|第|组|类型|目录)\s*$')
_LABEL_TAIL = re.compile(r'\s*(?:版本|型号|方案|编号|号|档|组|类|项|纸|型|规格|出口|按键|文件|目录|镜头|图|任务|路线)')
_GRAMMAR_TAIL = re.compile(r'[ \t]*(?:个|张|位|名|台|件|份|本|条|次|遍|段|页|年|月|日|天|岁|小时|分钟|秒|分|元|块钱|点|起|样|下|会儿|直|定|线|行|部|所|人|种|本身|定要|一模一样)')
_RESOLUTIONS = {144, 240, 288, 360, 480, 540, 576, 600, 704, 720, 736, 768, 864, 900, 960, 1024,
                1080, 1200, 1280, 1440, 1536, 1600, 1920, 2048, 2160, 2560,
                2880, 3200, 3840, 4320, 5120, 7680}
# Case is part of the format of conventional technical units, not a guess
# about the content. A bare P is only a supported-resolution abbreviation.
_SUFFIXES = {
    "D":"D", "P":"p", "K":"K", "G":"G", "M":"M", "T":"T",
    "B":"B", "S":"s", "C":"C", "A":"A", "X":"x",
    "KB":"KB", "MB":"MB", "GB":"GB", "TB":"TB", "PB":"PB",
    "KIB":"KiB", "MIB":"MiB", "GIB":"GiB", "TIB":"TiB",
    "HZ":"Hz", "KHZ":"kHz", "MHZ":"MHz", "GHZ":"GHz",
    "FPS":"FPS", "BPS":"bps", "KBPS":"kbps", "MBPS":"Mbps", "GBPS":"Gbps",
    "MM":"mm", "CM":"cm", "KM":"km", "KG":"kg",
    "W":"W", "V":"V", "MAH":"mAh", "WH":"Wh", "KWH":"kWh",
    "MS":"ms", "NS":"ns", "PX":"px", "DPI":"DPI", "PPI":"PPI",
    "TI":"Ti",
}
_PREFIXES = {
    "GPT":"GPT", "MP":"MP", "H":"H", "USB":"USB", "HDMI":"HDMI",
    "RTX":"RTX", "GTX":"GTX", "RX":"RX", "IPV":"IPv", "ISO":"ISO",
    "EP":"EP", "V":"V", "I":"i",
}
_LABELS = frozenset("ABCDEFGHIJKLMNOPQRSTUVWXYZ")


def _spell_options(words):
    """Recognize contiguous, separated, ASCII or fullwidth Latin letters."""
    def one(w):
        return r'[ \t]*'.join('['+c+chr(ord(c)+0xfee0)+']' for c in w)
    return '(?:'+'|'.join(one(w) for w in sorted(words,key=lambda w:(-len(w),w)))+')'


def _ascii_word(word):
    return ''.join(unicodedata.normalize('NFKC',word).split()).upper()


def _technical_integer(text):
    text=unicodedata.normalize('NFKC',text)
    if text.isascii() and text.isdecimal():
        return text
    if all(c in _ND_MAP for c in text):
        return _ndigits(text)
    if not all(c in _CN_MAP or c in _SMALL or c in _BIG for c in text):
        return None
    # Do not guess elided tens in colloquial "一百五", or malformed unit
    # sequences. Numeric code speech normally uses full units or digit reads.
    if re.search(r'[百千万亿][一二两三四五六七八九]$',text):
        return None
    if any(text.count(c)>1 for c in '十百千万亿') or re.search(r'[十百千万亿][十百千万亿]',text):
        return None
    v=cn2num(text)
    return str(v) if v is not None and 0 <= v <= 10**12 else None


def _technical_number(text):
    text=unicodedata.normalize('NFKC',text).replace(' ','').replace('\t','')
    parts=re.split('[点.]',text)
    if len(parts)>2:return None
    head=_technical_integer(parts[0])
    if head is None:return None
    if len(parts)==1:return head
    tail=parts[1]
    if not tail or not all(c in _ND_MAP or c.isascii() and c.isdecimal() for c in tail):
        return None
    return head+'.'+''.join(str(_ND_MAP[c]) if c in _ND_MAP else c for c in tail)


_TECH_SUFFIX_RE = re.compile(
    _TECH_LEFT + r'(?P<number>'+_TECH_NUMBER+r')[ \t]*(?P<unit>'+
    _spell_options(_SUFFIXES)+r')'+_TECH_RIGHT,re.I)
_TECH_PREFIX_RE = re.compile(
    _TECH_LEFT + r'(?P<prefix>'+_spell_options(set(_PREFIXES)|_LABELS)+r')[ \t]*'
    + r'(?P<number>'+_TECH_NUMBER+r')'
    + r'(?:[ \t]*(?P<o>[oOｏＯ]))?'
    + _TECH_RIGHT,re.I)


def _suffix_value(m):
    raw_num = unicodedata.normalize('NFKC', m['number']).replace(' ', '').replace('\t', '')
    if _indef_unit_prefix(m.string, m.start(), raw_num.split('点')[0].split('.')[0]):
        return None
    # Prevent backtracking past "点" in indefinite decimals like "几十点五GB" / "几百点五K"
    # so "五GB" is never converted to "5GB" while leaving "几十点" untouched.
    before = m.string[:m.start()]
    if re.search(r'(?:几[' + _NU + r']+|[数上成近过约破盈][十百千万亿]+)[' + _NU + r']*[ \t]*[点.．][ \t]*$', before):
        return None
    number=_technical_number(m['number'])
    unit=_ascii_word(m['unit'])
    if number is None:return None
    integer=number.isdecimal()
    # Standard dimension words and progressive-video resolutions, not an
    # arbitrary letter after a Chinese word or a component of a domain.
    if unit=='D' and not (integer and 1 <= int(number) <= 99):return None
    if unit=='P' and not (integer and int(number) in _RESOLUTIONS):return None
    if unit=='TI' and not (integer and 100 <= int(number) <= 9999):return None
    if unit=='TI':return number+' Ti'
    # Single-letter symbols with normal non-technical interpretations
    # require context, unlike unequivocal multi-letter units.
    before=m.string[:m.start()];after=m.string[m.end():]
    near=before[-12:] + after[:12]
    whole=not before.strip() and not after.strip(_WHOLE_EDGE)
    if unit=='C' and not (number=='3' and (whole or re.search(r'认证|标志|标准|证书|数码|电子|配件|产品',near))):
        return None
    if unit=='B' and not (whole or re.search(r'模型|参数|内存|字节|容量|体积|大小',near)):
        return None
    if unit=='S' and not (whole or re.search(r'时长|持续|延迟|播放|视频|动画|片段|帧|秒',near)):
        return None
    if unit=='A' and not (whole or re.search(r'电流|电源|充电|输出|景区|级|电压',near)):
        return None
    if unit=='X' and not (whole or re.search(r'倍率|变焦|放大|缩放|倍速',near)):
        return None
    return number+_SUFFIXES[unit]


def _prefix_value(m,text):
    prefix=_ascii_word(m['prefix'])
    number=_technical_number(m['number'])
    if number is None:return None
    before,after=text[:m.start()],text[m.end():]
    integer=number.isdecimal()
    whole=not before.strip(' \t') and not after.strip(_WHOLE_EDGE)
    # Words after the number like 三个/三张/三年 and 一起/一下/一样 are
    # ordinary Chinese prose, not version labels. Do not override them.
    if _GRAMMAR_TAIL.match(after):return None
    if m['o']:
        if prefix!='GPT' or not integer or int(number)!=4:return None
        return 'GPT-4o'
    if prefix=='GPT':
        if integer and not (1 <= int(number) <= 99):return None
    elif prefix=='MP':
        if not integer or int(number) not in (2,3,4):return None
    elif prefix=='H':
        if not integer or int(number) not in (1,2,3,4,264,265,266):return None
    elif prefix=='IPV':
        if number not in ('4','6'):return None
    elif prefix=='I':
        if number not in ('3','5','7','9') or not (whole or _LABEL_CONTEXT.search(before) or re.match(r'\s*(?:处理器|CPU|芯片|电脑|主机)',after,re.I)):
            return None
    elif prefix=='ISO':
        if not integer or not (100 <= int(number) <= 99999):return None
    elif prefix in ('RTX','GTX','RX'):
        if not integer or not (100 <= int(number) <= 99999):return None
    elif prefix in ('USB','HDMI','EP','V'):
        # Keep old cautious treatment of bare "V 一" and other tiny
        # incomplete snippets; explicit version/episode context is enough.
        if number=='1' and prefix=='V' and not _LABEL_TAIL.match(after):return None
        if prefix in ('USB','HDMI') and (len(number)>6 or float(number)>20):return None
    elif prefix in _LABELS:
        # A3 paper size or a clearly labelled numbered option/identifier.
        paper=prefix in ('A','B') and integer and 0 <= int(number) <= 10 and re.match(r'\s*(?:纸|尺寸|规格|张)',after)
        function=prefix=='F' and integer and 1 <= int(number) <= 24 and re.match(r'\s*(?:键|按键)',after)
        if not integer or len(number)>5 or not (whole or paper or function or _LABEL_CONTEXT.search(before) or _LABEL_TAIL.match(after)):
            return None
        if number=='1' and not (paper or function or _LABEL_TAIL.match(after)):
            return None
    return _PREFIXES.get(prefix,prefix)+number


_GPU_RE=re.compile(
    _TECH_LEFT + r'(?P<family>'+_spell_options(('RTX','GTX','RX'))+r')[ \t]*'
    + r'(?P<number>'+_TECH_INTEGER+r')[ \t]*(?P<variant>'
    + _spell_options(('TI','SUPER','XT','XTX'))+r')'+_TECH_RIGHT,re.I)


def _gpu_value(m):
    n=_technical_number(m['number']);family=_ascii_word(m['family'])
    v=_ascii_word(m['variant'])
    if not n or not n.isdecimal() or not 100<=int(n)<=99999:return None
    if family=='RX' and v not in ('XT','XTX'):return None
    if family!='RX' and v not in ('TI','SUPER'):return None
    return family+n+' '+('Ti' if v=='TI' else v)


def _address_context(text,start,end):
    left,right=text[:start],text[end:]
    if left.rstrip().endswith('@') or right.lstrip().startswith('@'):
        return True
    # CT punctuation/ASR can pad a domain or filename dot (including the
    # spoken "点"). Do not convert a numeric stem into a dimension/unit.
    dot=re.match(r'[ \t]*(?:[.．点]|DOT[ \t]+)[ \t]*([A-Za-z][A-Za-z0-9]{1,9})(?![A-Za-z0-9])',right,re.I)
    if dot and dot.group(1).lower() in _TLD|_FILE_EXT:
        return True
    return bool(re.search(r'[A-Za-z0-9][ \t]+[.．][ \t]*$',left))


def normalize_technical(text, skip=None):
    """Normalize bounded conventional number/Latin tokens. Skip caller-owned
    spans (explicit personal vocabulary) and non-address-safe matches."""
    if not text:return text
    spans=() if skip is None else tuple(skip)
    # Single left-to-right pass across both directions, so offsets used by
    # the caller's protection spans always refer to the original text.
    matches=[]
    for rx,builder in ((_GPU_RE,_gpu_value),
                        (_TECH_SUFFIX_RE,_suffix_value),
                        (_TECH_PREFIX_RE,lambda m:_prefix_value(m,text))):
        for m in rx.finditer(text):
            v=builder(m)
            if v is None or any(a<m.end() and m.start()<b for a,b in spans):
                continue
            if _address_context(text,m.start(),m.end()):continue
            matches.append((m.start(),m.end(),v))
    out=[];pos=0
    for a,b,v in sorted(matches,key=lambda x:(x[0],-(x[1]-x[0]))):
        if a<pos:continue
        out.extend((text[pos:a],v));pos=b
    return ''.join(out)+text[pos:]


def is_technical_token(text):
    """A registered grammar form by itself is an identifier, not prose."""
    if not text:return False
    for rx,builder in ((_GPU_RE,_gpu_value),
                        (_TECH_SUFFIX_RE,_suffix_value),
                        (_TECH_PREFIX_RE,lambda m:_prefix_value(m,text))):
        m=rx.fullmatch(text)
        if m and builder(m) is not None:return True
    if re.fullmatch(r'GPT-4o',text,re.I):return True
    return False

def _dot(g):
    return '%s.%s' % (g[0], g[1])


_RULES = [
    # 量词上限都放宽到「现实里念得出的长度」,并统一加 `_NU_NOT` 串首守卫 ——
    # 上限之外宁可整段不改,也不许回退到中间只转后半截(2026-10-31 体检 §3.1)。
    _r(_NU_NOT + r'([' + _NU + r']{2,8})年([' + _NU + r']{1,4})月([' + _NU + r']{1,4})([日号])', _date3),
    _r(_NU_NOT + r'([' + _NU + r']{2,8})年([' + _NU + r']{1,4})月', _date2),
    _r(_NU_NOT_CTX + r'([' + _NU + r']{1,4})月([' + _NU + r']{1,4})([日号])', _month_day, pass_match=True),
    _r(_NU_NOT_CTX + r'([' + _NU + r']{1,8})年', _year, pass_match=True),
    _r(_NU_NOT_CTX + r'([' + _NU + r']{1,4})月', _month, pass_match=True),
    # 时刻的**分钟**允许以「零/〇」开头(十二点零五分),否则整条匹配不到、
    # 会被下面的小数规则从「十」后面吃掉(2026-10-31 体检 §3.2)。
    _r(_NU_NOT_INDEF + r'([' + _SP + r'零〇]{1,3})点([' + _SP + r'零〇]{1,3})分', _hms),
    _r(_NU_NOT_INDEF + r'([' + _SP + r'零〇]{1,3})点(半|整)', _half),
    # 「X点YY」且 YY 含进位单位(十/百/千)⇒ 时刻(一点二十三 → 1点23)。
    # 必须排在小数规则**前面**;小数只会逐位念,不会出现「二十」这种进位读法。
    _r(_NU_NOT_INDEF + r'([' + _SP + r']{1,3})点([' + _NU + r']*[十百千][' + _NU + r']*)'
       r'(?![零〇一二两三四五六七八九十百千万亿])', _hm),
    _r(r'百分之([' + _NU + r']{1,6})(?:点([' + _N + r']{1,6}))?', _pct),
    # 小数点左边必须是一个**完整数字串**(二十六点七 → 26.7;旧规则只认单字,
    # 于是从「六」起步、把「二十」留成孤儿 —— 历史语料里 `二十6.7` 就是这么来的),
    # 且必须是串首(不然 `十二点零五` 会留下孤零零的「十」)。
    _r(_NU_NOT_INDEF + r'([' + _NU + r']{1,10})点([' + _N + r']{1,9})', _decimal, pass_match=True),
    # 「元」后跟「…次」是数学术语(一元二次方程),不是金额(2026-10-31 体检 §3.4)。
    # 该术语的「N元」永远是**单个小数字**(一元/二元/两元),所以:
    #   · 单个小数字 + 元 → 带这道守卫;
    #   · 单个单位字(十/百/千/万/亿)与多字数字(三十元 / 一百块钱 / 两千五百六十七元)
    #     → 不可能构成该术语,不设守卫(十元一次 照转成 10元一次)。
    # 「块钱」一律不受守卫影响(一块钱一次 照转成 1块钱一次)。
    _r(_NU_NOT_INDEF + r'([一二两三四五六七八九])(元(?![零〇一二两三四五六七八九十百千万亿]*次)|块钱)', _money, pass_match=True),
    _r(_NU_NOT_INDEF + r'([十百千万亿])(元|块钱)', _money, pass_match=True),
    _r(_NU_NOT_INDEF + r'([' + _NU + r']{2,10})(元|块钱)', _money, pass_match=True),
    _r(_NU_NOT_INDEF + r'([' + _NU + r']{1,10})(' + _UNITS + r')', _unit, pass_match=True),
    # 提示词 + 数字串(逐位):「验证码是一二三四五」→「验证码是12345」
    _r(r'(' + _CUES + r')(是|为|叫做|:|:)?([' + _ND + r']{2,})', _after_cue),
    # 「点」夹在 ASCII 之间 → `.`(域名 / 文件名):AGENTS 点 M D → AGENTS.M D
    # 右边**必须是字母**(点后面那截是后缀/顶级域名);所以 `3点15分` 这种
    # 时刻/小数不会被误伤 —— 那是上面 `_hms` 的产物,右边是数字。
    _r(r'([A-Za-z0-9]) ?点 ?([A-Za-z])', _dot),
    # 拉丁词(可隔一个空格)+ 1~4 位汉字数字 → 并成阿拉伯数字:MP 四 → MP4 / V 二版本 → V2版本
    # 右边只认:非汉字(空格/标点/结尾/ASCII)或 `_MODEL_TAIL` 里那几个版本类字
    # —— 「OMP 一样」这种常用词因此不会被误判成型号。
    # 空格单独捕获 + 数字后那个字符也捕获:`_model_num` 要拿它们挡掉「词 + 空格 + 一」
    # (PPT 一 / C 一 班),以及识别 `V 一版本` 这种真型号。
    _r(r'(?<![A-Za-z0-9])([A-Za-z][A-Za-z0-9]*)( ?)([' + _ND + r']{1,4})'
       r'(?![' + _ND + r'])(?=($|[' + _MODEL_TAIL + r']|[^\u4e00-\u9fff]))', _model_num),
]


# 整句两侧允许的空白/句尾标点(不参与「是不是纯数字」的判断)
_WHOLE_EDGE = ' \t\u3002.\uff0c,\u3001;\uff1b:\uff1a!\uff01?\uff1f'   # 空白 + 。.，,、;；:：!！?？


def whole_digits(text):
    """整句就是一个数字串(允许首尾空白与句尾标点)-> 逐位阿拉伯数字;否则 None。

    用户场景(2026-10-30 报的):读验证码时说一串数字,期待的是 `12345`,
    拿到的是「一二三四五」。判据只看**整句**:夹在句子中间的数字串一律交给
    提示词规则(见 `_CUES`)—— 猜错一次就是把用户的话改坏。
    """
    if text is None:
        return None
    core = text.strip(_WHOLE_EDGE)
    if len(core) < 2:
        return None
    return _ndigits(core)


# “点一” is still ambiguous until another character arrives. Do not let
# a decimal rule consume the first character of “一起/一定/一刻/一线…”.
_POINT_WORD = re.compile(
    r'(?<!百分之)(?<![' + _NU + r'])([' + _NU + r']{1,3}点一)(?=起|定|刻|次|线|到|点|早|直|会儿|上来|下子)'
)
_PENDING_PERCENT = re.compile(r'百分之[' + _NU + r']{1,6}点?$')
_PENDING_POINT = re.compile(r'(?<!百分之)(?<![' + _NU + r'])([' + _NU + r']{1,3}点一)$')


def normalize(text, *, final=True, technical_skip=None):
    """汉字数字 -> 阿拉伯数字。改不动就原样返回。"""
    if not text:
        return text
    # Personal vocabulary spans are authoritative. Mask only for ITN, then
    # restore before the punctuation model (never send placeholders to it).
    owned={}
    if technical_skip:
        chunks=[];pos=0
        for a,b in sorted(technical_skip):
            a=max(pos,a)
            if b<=a:continue
            chunks.append(text[pos:a])
            key='\x01u%d\x02'%len(owned)
            owned[key]=text[a:b]
            chunks.append(key);pos=b
        text=''.join(chunks)+text[pos:]
    # Before generic Han numeral expansion, recognize bounded numeric/Latin
    # technical tokens. Ordinary prose and unknown names retain old behavior.
    t, hold = _protect(normalize_technical(text))

    def preserve(m):
        key = '\x01w%d\x02' % len(hold)
        hold[key] = m.group(0)
        return key

    t = _POINT_WORD.sub(preserve, t)
    if not final:
        # Do not emit a hybrid "3%点" in between "百分之三" and "百分之三点五".
        t = _PENDING_PERCENT.sub(preserve, t)
        t = _PENDING_POINT.sub(preserve, t)
    # 整句数字串先判:放在 `_protect` 之后 —— 保护词占位符会打断「整句纯数字」,
    # 所以「一五一十」这类熟语不会被当号码改掉。
    whole = whole_digits(t)
    if whole is not None:
        return whole
    for rx, f in _RULES:
        t = rx.sub(f, t)
    return _restore(_restore(t, hold),owned)


# ------------------------------------------------------------------ selftest
CASES = [
    ('明天下午三点一起去看展吧', '明天下午三点一起去看展吧'),
    ('晚上七点一起吃饭', '晚上七点一起吃饭'),
    ('下午三点一刻开会', '下午三点一刻开会'),
    ('十点一定要出发', '十点一定要出发'),
    ('约在下午三点一次说清楚', '约在下午三点一次说清楚'),
    ('我们三点一线的生活', '我们三点一线的生活'),
    ('这件事有一点一点的变化', '这件事有一点一点的变化'),
    ('明天的会九点一到就开始', '明天的会九点一到就开始'),
    ('三点一', '3.1'),
    ('百分之三点一', '3.1%'),
    ('百分之三点一到百分之三点二', '3.1%到3.2%'),
    ('三点一四', '3.14'),
    ('二零二五年三月十五日出发', '2025年3月15日出发'),
    ('二零二六年一月一号开始', '2026年1月1号开始'),
    ('三月十五日交', '3月15日交'),
    ('十二月三十一号截止', '12月31号截止'),
    ('我下午三点十五分开会', '我下午3点15分开会'),
    ('九点半到', '9点半到'),
    ('百分之三十七的人同意', '37%的人同意'),
    ('百分之百正确', '100%正确'),
    ('占比百分之三点五', '占比3.5%'),
    ('三十元一份', '30元一份'),
    ('一百块钱', '100块钱'),
    ('三点一四一五九二六', '3.1415926'),
    ('买了三十四个', '买了34个'),
    ('来了十八个人', '来了18个人'),
    ('他今年三十五岁', '他今年35岁'),
    ('一共有三千五百米', '一共有3500米'),
    ('一点小事', '一点小事'),
    ('有一点问题', '有一点问题'),
    ('他十分高兴', '他十分高兴'),
    ('等我一下', '等我一下'),
    ('三天两头跑来', '三天两头跑来'),
    ('一年半载回不来', '一年半载回不来'),
    ('四人帮的事', '四人帮的事'),
    ('一个劲地说', '一个劲地说'),
    ('一两年就好了', '一两年就好了'),
    ('我有一个想法', '我有一个想法'),
    ('这件事我一个人干', '这件事我一个人干'),
    ('一条新消息', '一条新消息'),
    ('两小时后', '两小时后'),
    ('十二分钟就好', '12分钟就好'),
    ('hello world 一二三', 'hello world 一二三'),
    ('没有数字的句子,原样返回。', '没有数字的句子,原样返回。'),
    # --- 逐位数字串(验证码 / 号码),2026-10-30 用户报的那条 ---
    ('一二三四五', '12345'),                        # 整句就是号码
    ('零五零一', '0501'),                           # 前导零要留住
    ('我的验证码是九零三七二一', '我的验证码是903721'),
    ('验证码:一二三四五。', '验证码:12345。'),
    ('电话是幺零零八六', '电话是10086'),             # 幺 = 1
    ('身份证号四四零三零六', '身份证号440306'),
    ('一五一十地说', '一五一十地说'),                # 熟语保护
    ('他数了一遍一二三四五', '他数了一遍一二三四五'),   # 句子中间、又没有提示词:不动
    ('一二三四五六七八九十', '一二三四五六七八九十'),   # 含「十」= 数数,不是号码
    # --- 型号 / 版本 / 域名(2026-10-31 用户实测那三条)---
    ('MP 四', 'MP4'),                                # 型号:拉丁词 + 汉字数字
    ('V 二版本', 'V2版本'),
    ('MP 三', 'MP3'),
    ('GPT 五 出来了吗', 'GPT5 出来了吗'),
    ('AGENTS 点 M D', 'AGENTS.M D'),                 # 「点」夹在 ASCII 之间 → `.`(空格交给合并规则)
    ('SAAAI 点 COM', 'SAAAI.COM'),
    ('三点五', '3.5'),                               # 小数点规则先跑,不受「点」规则影响
    ('下午三点开个会', '下午三点开个会'),             # 只有「点半/点分」才转时刻;裸「点」不动
    ('hello world 一二三', 'hello world 一二三'),      # 常见英文词 + 汉字数字:不动(原用例)
    ('MP 三个', 'MP 三个'),                          # 后面是量词 = 数量,不是型号
    # 全语料回归抓到的假阳性(2026-10-31):拉丁词后面跟的**常用词**不许被当成型号
    ('跟我们 OMP 一样', '跟我们 OMP 一样'),
    ('OMP 一下就好', 'OMP 一下就好'),
    ('这个是 V 二区', '这个是 V2区'),                  # 版本类字(区)才转
    # --- 2026-10-31 体检 §3:长数字被截断 / 时刻被小数规则抢先 / 数学术语 / 型号白名单 ---
    ('两千五百六十七元', '2567元'),                   # §3.1 量词上限导致回退到「千」起步
    ('两千零二十四年十月', '2024年10月'),              # §3.1 同上(年份被切成「24年」)
    ('一千二百三十四元', '1234元'),
    ('十二点零五分', '12点05分'),                     # §3.2 `_hms` 分钟不含零/〇
    ('一点二十三', '1点23'),                          # §3.2 小数规则只吃了「二」
    ('十二点零五', '12.05'),                         # 无「分」的纯数字小数:整段转(不再是「十2.05」)
    ('二十六点七', '26.7'),                          # 历史语料 `二十6.7` 的根因:左半边被留成孤儿
    ('一元二次方程', '一元二次方程'),                  # §3.4 数学术语不是金额
    ('三元二次方程组', '三元二次方程组'),
    ('PPT 一', 'PPT 一'),                            # §3.4 空格 + 「一」不是型号数字
    ('方案 A 一', '方案 A 一'),
    ('ISO 一', 'ISO 一'),
    ('C 一 班', 'C 一 班'),
    ('MP 一', 'MP 一'),                              # 同上(空格 + 「一」一律不并;`MP 四` 照旧转)
    # --- 概数范围保护(2026-12-31 实测「两三秒」→「23秒」) ---
    ('都有感觉两三秒了', '都有感觉两三秒了'),
    ('等了三四个小时', '等了三四个小时'),
    ('五六个人过来', '五六个人过来'),
    ('一两分钟就好', '一两分钟就好'),
    ('试了两三次', '试了两三次'),
    ('十二三秒左右', '十二三秒左右'),
    ('两三千个文件', '两三千个文件'),
    ('大概三四百米', '大概三四百米'),
    ('八九十个人', '八九十个人'),
    ('四五块钱', '四五块钱'),
    ('二十三秒', '23秒'),
    ('一九九九年', '1999年'),
    # --- 不定数/概数前缀保护(2027-01-02 实测「几十遍/几百遍/几万遍」→「几10遍/几100遍/几10000遍」) ---
    ('我跟你说了几百遍了', '我跟你说了几百遍了'),
    ('几十遍几百遍几万遍', '几十遍几百遍几万遍'),
    ('几千次', '几千次'),
    ('几万个', '几万个'),
    ('好几百遍', '好几百遍'),
    ('好几十次', '好几十次'),
    ('哪几百条', '哪几百条'),
    ('几百万个', '几百万个'),
    ('几千万条', '几千万条'),
    ('数百遍', '数百遍'),
    ('数十个', '数十个'),
    ('数千条', '数千条'),
    ('数万人', '数万人'),
    ('上百遍', '上百遍'),
    ('上千次', '上千次'),
    ('上万条', '上万条'),
    ('上百万个', '上百万个'),
    ('成百上千个', '成百上千个'),
    ('成千上万个', '成千上万个'),
    ('近百人', '近百人'),
    ('过千万个', '过千万个'),
    ('百十个', '百十个'),
    ('千百次', '千百次'),
    ('几百元', '几百元'),
    ('几十块钱', '几十块钱'),
    ('几百块钱', '几百块钱'),
    ('数百元', '数百元'),
    ('几百点五', '几百点五'),
    ('几百K', '几百K'),
    ('几十GB', '几十GB'),
    ('几千MB', '几千MB'),
    ('数百FPS', '数百FPS'),
    ('上百W', '上百W'),
    ('参数五十个', '参数50个'),
    ('超过二十个', '超过20个'),
    ('完成十次', '完成10次'),
    ('超过十个', '超过10个'),
    ('加上十个', '加上10个'),
    ('最近十个', '最近10个'),
    ('倒数十分钟', '倒数10分钟'),
    ('大约十个', '大约10个'),
    ('最近十五天', '最近十五天'),
    ('完成三十次', '完成30次'),
    ('十 GB', '10GB'),
    ('一百五十K', '150K'),
    ('几十点五GB', '几十点五GB'),
    ('几百点五K', '几百点五K'),
    ('好几十点五GB', '好几十点五GB'),
    ('几十点十分', '几十点十分'),
    ('几十点零五分', '几十点零五分'),
    ('几十点半', '几十点半'),
    ('几十点二十', '几十点二十'),
    ('约百人', '约百人'),
    ('破万次', '破万次'),
    ('近百年', '近百年'),
    ('过千年', '过千年'),
    ('成百年', '成百年'),
    ('参数十个', '参数10个'),
    ('人数十人', '人数10人'),
    ('总数千条', '总数1000条'),
    ('帧数百FPS', '帧数100FPS'),
    ('三点五 GB', '3.5GB'),
    ('十点五GB', '10.5GB'),
]


PARTIAL_CASES = [
    ('明天下午三点一', '明天下午三点一'),
    ('明天下午三点一起', '明天下午三点一起'),
    ('明天下午三点一起 review API', '明天下午三点一起 review API'),
    ('数值三点一四', '数值3.14'),
    ('上涨百分之三', '上涨百分之三'),
    ('上涨百分之三点', '上涨百分之三点'),
    ('上涨百分之三点一', '上涨3.1%'),
    ('上涨百分之三点五', '上涨3.5%'),
    ('上涨百分之三今天', '上涨3%今天'),
]

def _selftest():
    bad = 0
    for src, want in PARTIAL_CASES:
        got = normalize(src, final=False)
        if got != want:
            bad += 1
            print('FAIL partial: %r -> %r (期望 %r)' % (src, got, want))
    count = len(CASES) + len(PARTIAL_CASES)
    for src, want in CASES:
        got = normalize(src)
        ok = got == want
        if not ok:
            bad += 1
        print('%s  %-22s -> %-22s %s' % ('ok  ' if ok else 'FAIL', src, got,
                                         '' if ok else '(期望 %s)' % want))
    print('\n%d/%d 通过' % (count - bad, count))
    return bad


if __name__ == '__main__':
    sys.stdout.reconfigure(encoding='utf-8', errors='replace')
    if len(sys.argv) > 1:
        print(normalize(' '.join(sys.argv[1:])))
    else:
        sys.exit(1 if _selftest() else 0)
