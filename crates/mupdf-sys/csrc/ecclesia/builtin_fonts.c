/* EcclesiaPDF built-in font resolver for MuPDF (replaces MuPDF's static noto.c).
 *
 * Rather than linking tens of megabytes of Noto/CJK font binaries into the
 * executable, this table resolves Base-14, Charis SIL, and optional Noto/CJK
 * font packs through a process-wide callback registered via
 * ecclesia_set_builtin_font_loader(). Lookups are memoized per table entry
 * across a loader generation counter so repeated font queries stay O(1).
 */

#include "mupdf/fitz.h"
#include "mupdf/ucdn.h"
#include "ecclesia/builtin_fonts.h"

#include <string.h>

#ifdef _WIN32
#include <windows.h>
static INIT_ONCE g_font_init_once = INIT_ONCE_STATIC_INIT;
static CRITICAL_SECTION g_font_cs;

static BOOL CALLBACK ec_font_init_cb(PINIT_ONCE once, PVOID param, PVOID *ctx_out)
{
	(void)once;
	(void)param;
	(void)ctx_out;
	InitializeCriticalSection(&g_font_cs);
	return TRUE;
}

static void ec_font_lock(void)
{
	InitOnceExecuteOnce(&g_font_init_once, ec_font_init_cb, NULL, NULL);
	EnterCriticalSection(&g_font_cs);
}

static void ec_font_unlock(void)
{
	LeaveCriticalSection(&g_font_cs);
}
#else
#include <pthread.h>
static pthread_mutex_t g_font_mutex = PTHREAD_MUTEX_INITIALIZER;

static void ec_font_lock(void)
{
	pthread_mutex_lock(&g_font_mutex);
}

static void ec_font_unlock(void)
{
	pthread_mutex_unlock(&g_font_mutex);
}
#endif

#ifndef NOTO_TANGUT
#define NOTO_TANGUT 1
#endif
#ifndef NOTO_SIGNWRITING
#define NOTO_SIGNWRITING 1
#endif

enum {
	EC_SCRIPT_MUSIC = UCDN_LAST_SCRIPT + 1,
	EC_SCRIPT_MATH,
	EC_SCRIPT_SYMBOLS,
	EC_SCRIPT_SYMBOLS2,
	EC_SCRIPT_EMOJI,
	EC_SCRIPT_CJKV
};

enum {
	EC_FONT_BOLD = 1,
	EC_FONT_ITALIC = 2
};

#define MUPDF_SCRIPT_MUSIC EC_SCRIPT_MUSIC
#define MUPDF_SCRIPT_MATH EC_SCRIPT_MATH
#define MUPDF_SCRIPT_SYMBOLS EC_SCRIPT_SYMBOLS
#define MUPDF_SCRIPT_SYMBOLS2 EC_SCRIPT_SYMBOLS2
#define MUPDF_SCRIPT_EMOJI EC_SCRIPT_EMOJI
#define MUPDF_SCRIPT_CJKV EC_SCRIPT_CJKV

#define BOLD EC_FONT_BOLD
#define ITALIC EC_FONT_ITALIC
#define REGULAR 0
#define NO_SUBFONT 0
#define ANY_SCRIPT -1
#define END_OF_DATA -2

typedef struct {
	const char *symbol_name;
	const char *family;
	int script;
	int lang;
	int subfont;
	int attr;
	const unsigned char *cached_data;
	int cached_size;
	unsigned int cached_gen;
} ecclesia_font_entry;

#define FONT(FORGE, NAME, NAME2, SCRIPT, LANG, SUBFONT, ATTR) \
	{ #NAME, NAME2, SCRIPT, LANG, SUBFONT, ATTR, NULL, 0, 0 },
#define ALIAS(FORGE, NAME, NAME2, SCRIPT, LANG, SUBFONT, ATTR) \
	{ #NAME, NAME2, SCRIPT, LANG, SUBFONT, ATTR, NULL, 0, 0 },
#define EMPTY(SCRIPT) \
	{ NULL, "", SCRIPT, FZ_LANG_UNSET, NO_SUBFONT, REGULAR, NULL, 0, 0 },

static ecclesia_font_entry g_font_table[] = {
#include "font-table.h"
	{ NULL, "", END_OF_DATA, FZ_LANG_UNSET, NO_SUBFONT, REGULAR, NULL, 0, 0 }
};

#undef FONT
#undef ALIAS
#undef EMPTY

static ecclesia_builtin_font_loader g_loader = NULL;
static unsigned int g_loader_gen = 1;

void ecclesia_set_builtin_font_loader(ecclesia_builtin_font_loader loader)
{
	ec_font_lock();
	g_loader = loader;
	g_loader_gen++;
	if (g_loader_gen == 0)
		g_loader_gen = 1;
	ec_font_unlock();
}

/* Converts a MuPDF font-table symbol (e.g. "NimbusRoman_Regular_cff") into its
 * canonical file name ("NimbusRoman-Regular.cff"): last '_' becomes '.', earlier
 * '_' become '-'. */
static void symbol_to_filename(const char *sym, char *out, size_t out_cap)
{
	size_t len = strlen(sym);
	size_t last_us = len;
	size_t i;

	if (len >= out_cap)
		len = out_cap - 1;
	for (i = 0; i < len; i++)
	{
		if (sym[i] == '_')
			last_us = i;
	}
	for (i = 0; i < len; i++)
	{
		if (sym[i] == '_')
			out[i] = (i == last_us) ? '.' : '-';
		else
			out[i] = sym[i];
	}
	out[len] = '\0';
}

static const unsigned char *resolve_entry(ecclesia_font_entry *e, int *size)
{
	unsigned int gen;
	ecclesia_builtin_font_loader loader;
	char fname[160];
	int loaded_size = 0;
	const unsigned char *data;

	if (!e->symbol_name)
	{
		*size = 0;
		return NULL;
	}

	ec_font_lock();
	gen = g_loader_gen;
	if (e->cached_gen == gen)
	{
		*size = e->cached_size;
		data = e->cached_data;
		ec_font_unlock();
		return data;
	}
	loader = g_loader;
	ec_font_unlock();

	if (!loader)
	{
		*size = 0;
		return NULL;
	}

	symbol_to_filename(e->symbol_name, fname, sizeof fname);
	data = loader(fname, &loaded_size);
	if (!data || loaded_size < 0)
	{
		data = NULL;
		loaded_size = 0;
	}

	ec_font_lock();
	if (g_loader_gen == gen)
	{
		e->cached_data = data;
		e->cached_size = loaded_size;
		e->cached_gen = gen;
	}
	ec_font_unlock();

	*size = loaded_size;
	return data;
}

static const unsigned char *search_by_script_lang_strict(int *size, int *subfont, int script, int language)
{
	ecclesia_font_entry *e;

	if (subfont)
		*subfont = 0;

	for (e = g_font_table; e->script != END_OF_DATA; e++)
	{
		const unsigned char *data;
		if (script != ANY_SCRIPT && e->script != script)
			continue;
		if (e->lang != language)
			continue;
		data = resolve_entry(e, size);
		if (data)
		{
			if (subfont)
				*subfont = e->subfont;
			return data;
		}
	}

	*size = 0;
	return NULL;
}

static const unsigned char *search_by_script_lang(int *size, int *subfont, int script, int language)
{
	const unsigned char *result = search_by_script_lang_strict(size, subfont, script, language);
	if (!result && language != FZ_LANG_UNSET)
		result = search_by_script_lang_strict(size, subfont, script, FZ_LANG_UNSET);
	return result;
}

static const unsigned char *search_by_family(int *size, const char *family, int attr)
{
	ecclesia_font_entry *e;

	if (!family || !family[0])
	{
		*size = 0;
		return NULL;
	}

	for (e = g_font_table; e->script != END_OF_DATA; e++)
	{
		const unsigned char *data;
		if (!e->family[0] || e->attr != attr)
			continue;
		if (fz_strcasecmp(e->family, family) == 0)
		{
			data = resolve_entry(e, size);
			if (data)
				return data;
		}
	}

	*size = 0;
	return NULL;
}

const unsigned char *fz_lookup_base14_font(fz_context *ctx, const char *name, int *size)
{
	(void)ctx;
	if (!name)
	{
		*size = 0;
		return NULL;
	}

	switch (name[0])
	{
	case 'C':
		if (!strcmp(name, "Courier")) return search_by_family(size, "Courier", REGULAR);
		if (!strcmp(name, "Courier-Oblique")) return search_by_family(size, "Courier", ITALIC);
		if (!strcmp(name, "Courier-Bold")) return search_by_family(size, "Courier", BOLD);
		if (!strcmp(name, "Courier-BoldOblique")) return search_by_family(size, "Courier", BOLD | ITALIC);
		break;
	case 'H':
		if (!strcmp(name, "Helvetica")) return search_by_family(size, "Helvetica", REGULAR);
		if (!strcmp(name, "Helvetica-Oblique")) return search_by_family(size, "Helvetica", ITALIC);
		if (!strcmp(name, "Helvetica-Bold")) return search_by_family(size, "Helvetica", BOLD);
		if (!strcmp(name, "Helvetica-BoldOblique")) return search_by_family(size, "Helvetica", BOLD | ITALIC);
		break;
	case 'T':
		if (!strcmp(name, "Times-Roman")) return search_by_family(size, "Times", REGULAR);
		if (!strcmp(name, "Times-Italic")) return search_by_family(size, "Times", ITALIC);
		if (!strcmp(name, "Times-Bold")) return search_by_family(size, "Times", BOLD);
		if (!strcmp(name, "Times-BoldItalic")) return search_by_family(size, "Times", BOLD | ITALIC);
		break;
	case 'S':
		if (!strcmp(name, "Symbol")) return search_by_family(size, "Symbol", REGULAR);
		break;
	case 'Z':
		if (!strcmp(name, "ZapfDingbats")) return search_by_family(size, "ZapfDingbats", REGULAR);
		break;
	default:
		break;
	}

	*size = 0;
	return NULL;
}

const unsigned char *fz_lookup_builtin_font(fz_context *ctx, const char *family, int is_bold, int is_italic, int *size)
{
	(void)ctx;
	return search_by_family(size, family, (is_bold ? BOLD : 0) | (is_italic ? ITALIC : 0));
}

const unsigned char *fz_lookup_cjk_font(fz_context *ctx, int ordering, int *size, int *subfont)
{
	int lang = FZ_LANG_UNSET;
	(void)ctx;
	switch (ordering)
	{
	case FZ_ADOBE_JAPAN: lang = FZ_LANG_ja; break;
	case FZ_ADOBE_KOREA: lang = FZ_LANG_ko; break;
	case FZ_ADOBE_GB: lang = FZ_LANG_zh_Hans; break;
	case FZ_ADOBE_CNS: lang = FZ_LANG_zh_Hant; break;
	default: break;
	}
	return search_by_script_lang(size, subfont, UCDN_SCRIPT_HAN, lang);
}

int fz_lookup_cjk_ordering_by_language(const char *lang)
{
	if (!lang) return -1;
	if (!strcmp(lang, "zh-Hant") || !strcmp(lang, "zh-TW") || !strcmp(lang, "zh-HK")) return FZ_ADOBE_CNS;
	if (!strcmp(lang, "zh-Hans") || !strcmp(lang, "zh-CN")) return FZ_ADOBE_GB;
	if (!strcmp(lang, "ja")) return FZ_ADOBE_JAPAN;
	if (!strcmp(lang, "ko")) return FZ_ADOBE_KOREA;
	return -1;
}

static int cjk_language_from_tag(const char *lang)
{
	if (!lang) return FZ_LANG_UNSET;
	if (!strcmp(lang, "zh-Hant") || !strcmp(lang, "zh-TW") || !strcmp(lang, "zh-HK")) return FZ_LANG_zh_Hant;
	if (!strcmp(lang, "zh-Hans") || !strcmp(lang, "zh-CN")) return FZ_LANG_zh_Hans;
	if (!strcmp(lang, "ja")) return FZ_LANG_ja;
	if (!strcmp(lang, "ko")) return FZ_LANG_ko;
	return FZ_LANG_UNSET;
}

const unsigned char *fz_lookup_cjk_font_by_language(fz_context *ctx, const char *lang, int *size, int *subfont)
{
	(void)ctx;
	return search_by_script_lang(size, subfont, UCDN_SCRIPT_HAN, cjk_language_from_tag(lang));
}

const unsigned char *fz_lookup_noto_font(fz_context *ctx, int script, int language, int *size, int *subfont)
{
	(void)ctx;
	return search_by_script_lang(size, subfont, script, language);
}

const unsigned char *fz_lookup_noto_math_font(fz_context *ctx, int *size)
{
	(void)ctx;
	return search_by_script_lang(size, NULL, EC_SCRIPT_MATH, FZ_LANG_UNSET);
}

const unsigned char *fz_lookup_noto_music_font(fz_context *ctx, int *size)
{
	(void)ctx;
	return search_by_script_lang(size, NULL, EC_SCRIPT_MUSIC, FZ_LANG_UNSET);
}

const unsigned char *fz_lookup_noto_symbol1_font(fz_context *ctx, int *size)
{
	(void)ctx;
	return search_by_script_lang(size, NULL, EC_SCRIPT_SYMBOLS, FZ_LANG_UNSET);
}

const unsigned char *fz_lookup_noto_symbol2_font(fz_context *ctx, int *size)
{
	(void)ctx;
	return search_by_script_lang(size, NULL, EC_SCRIPT_SYMBOLS2, FZ_LANG_UNSET);
}

const unsigned char *fz_lookup_noto_emoji_font(fz_context *ctx, int *size)
{
	(void)ctx;
	return search_by_script_lang(size, NULL, EC_SCRIPT_EMOJI, FZ_LANG_UNSET);
}

const unsigned char *fz_lookup_noto_boxes_font(fz_context *ctx, int *size)
{
	(void)ctx;
	return search_by_family(size, "Nimbus Boxes", REGULAR);
}

const char *fz_lookup_noto_stem_from_script(fz_context *ctx, int script, int language)
{
	(void)ctx;
	switch (script)
	{
	default:
	case UCDN_SCRIPT_COMMON:
	case UCDN_SCRIPT_INHERITED:
	case UCDN_SCRIPT_UNKNOWN:
		return NULL;
	case UCDN_SCRIPT_HANGUL: return "KR";
	case UCDN_SCRIPT_HIRAGANA: return "JP";
	case UCDN_SCRIPT_KATAKANA: return "JP";
	case UCDN_SCRIPT_BOPOMOFO: return "TC";
	case UCDN_SCRIPT_HAN:
		switch (language)
		{
		case FZ_LANG_ja: return "JP";
		case FZ_LANG_ko: return "KR";
		case FZ_LANG_zh_Hans: return "SC";
		default: return "TC";
		}
	case UCDN_SCRIPT_LATIN:
	case UCDN_SCRIPT_GREEK:
	case UCDN_SCRIPT_CYRILLIC:
		return "";
	case UCDN_SCRIPT_ARABIC: return "Naskh";
	case UCDN_SCRIPT_ARMENIAN: return "Armenian";
	case UCDN_SCRIPT_HEBREW: return "Hebrew";
	case UCDN_SCRIPT_SYRIAC: return "Syriac";
	case UCDN_SCRIPT_THAANA: return "Thaana";
	case UCDN_SCRIPT_DEVANAGARI: return "Devanagari";
	case UCDN_SCRIPT_BENGALI: return "Bengali";
	case UCDN_SCRIPT_GURMUKHI: return "Gurmukhi";
	case UCDN_SCRIPT_GUJARATI: return "Gujarati";
	case UCDN_SCRIPT_ORIYA: return "Oriya";
	case UCDN_SCRIPT_TAMIL: return "Tamil";
	case UCDN_SCRIPT_TELUGU: return "Telugu";
	case UCDN_SCRIPT_KANNADA: return "Kannada";
	case UCDN_SCRIPT_MALAYALAM: return "Malayalam";
	case UCDN_SCRIPT_SINHALA: return "Sinhala";
	case UCDN_SCRIPT_THAI: return "Thai";
	case UCDN_SCRIPT_LAO: return "Lao";
	case UCDN_SCRIPT_TIBETAN: return "Tibetan";
	case UCDN_SCRIPT_MYANMAR: return "Myanmar";
	case UCDN_SCRIPT_GEORGIAN: return "Georgian";
	case UCDN_SCRIPT_ETHIOPIC: return "Ethiopic";
	case UCDN_SCRIPT_CHEROKEE: return "Cherokee";
	case UCDN_SCRIPT_CANADIAN_ABORIGINAL: return "CanadianAboriginal";
	case UCDN_SCRIPT_OGHAM: return "Ogham";
	case UCDN_SCRIPT_RUNIC: return "Runic";
	case UCDN_SCRIPT_KHMER: return "Khmer";
	case UCDN_SCRIPT_MONGOLIAN: return "Mongolian";
	case UCDN_SCRIPT_YI: return "Yi";
	case UCDN_SCRIPT_OLD_ITALIC: return "OldItalic";
	case UCDN_SCRIPT_GOTHIC: return "Gothic";
	case UCDN_SCRIPT_DESERET: return "Deseret";
	case UCDN_SCRIPT_TAGALOG: return "Tagalog";
	case UCDN_SCRIPT_HANUNOO: return "Hanunoo";
	case UCDN_SCRIPT_BUHID: return "Buhid";
	case UCDN_SCRIPT_TAGBANWA: return "Tagbanwa";
	case UCDN_SCRIPT_LIMBU: return "Limbu";
	case UCDN_SCRIPT_TAI_LE: return "TaiLe";
	case UCDN_SCRIPT_LINEAR_B: return "LinearB";
	case UCDN_SCRIPT_UGARITIC: return "Ugaritic";
	case UCDN_SCRIPT_SHAVIAN: return "Shavian";
	case UCDN_SCRIPT_OSMANYA: return "Osmanya";
	case UCDN_SCRIPT_CYPRIOT: return "Cypriot";
	case UCDN_SCRIPT_BUGINESE: return "Buginese";
	case UCDN_SCRIPT_COPTIC: return "Coptic";
	case UCDN_SCRIPT_NEW_TAI_LUE: return "NewTaiLue";
	case UCDN_SCRIPT_GLAGOLITIC: return "Glagolitic";
	case UCDN_SCRIPT_TIFINAGH: return "Tifinagh";
	case UCDN_SCRIPT_SYLOTI_NAGRI: return "SylotiNagri";
	case UCDN_SCRIPT_OLD_PERSIAN: return "OldPersian";
	case UCDN_SCRIPT_KHAROSHTHI: return "Kharoshthi";
	case UCDN_SCRIPT_BALINESE: return "Balinese";
	case UCDN_SCRIPT_CUNEIFORM: return "Cuneiform";
	case UCDN_SCRIPT_PHOENICIAN: return "Phoenician";
	case UCDN_SCRIPT_PHAGS_PA: return "PhagsPa";
	case UCDN_SCRIPT_NKO: return "NKo";
	case UCDN_SCRIPT_SUNDANESE: return "Sundanese";
	case UCDN_SCRIPT_LEPCHA: return "Lepcha";
	case UCDN_SCRIPT_OL_CHIKI: return "OlChiki";
	case UCDN_SCRIPT_VAI: return "Vai";
	case UCDN_SCRIPT_SAURASHTRA: return "Saurashtra";
	case UCDN_SCRIPT_KAYAH_LI: return "KayahLi";
	case UCDN_SCRIPT_REJANG: return "Rejang";
	case UCDN_SCRIPT_LYCIAN: return "Lycian";
	case UCDN_SCRIPT_CARIAN: return "Carian";
	case UCDN_SCRIPT_LYDIAN: return "Lydian";
	case UCDN_SCRIPT_CHAM: return "Cham";
	case UCDN_SCRIPT_TAI_THAM: return "TaiTham";
	case UCDN_SCRIPT_TAI_VIET: return "TaiViet";
	case UCDN_SCRIPT_AVESTAN: return "Avestan";
	case UCDN_SCRIPT_EGYPTIAN_HIEROGLYPHS: return "EgyptianHieroglyphs";
	case UCDN_SCRIPT_SAMARITAN: return "Samaritan";
	case UCDN_SCRIPT_LISU: return "Lisu";
	case UCDN_SCRIPT_BAMUM: return "Bamum";
	case UCDN_SCRIPT_JAVANESE: return "Javanese";
	case UCDN_SCRIPT_MEETEI_MAYEK: return "MeeteiMayek";
	case UCDN_SCRIPT_IMPERIAL_ARAMAIC: return "ImperialAramaic";
	case UCDN_SCRIPT_OLD_SOUTH_ARABIAN: return "OldSouthArabian";
	case UCDN_SCRIPT_INSCRIPTIONAL_PARTHIAN: return "InscriptionalParthian";
	case UCDN_SCRIPT_INSCRIPTIONAL_PAHLAVI: return "InscriptionalPahlavi";
	case UCDN_SCRIPT_OLD_TURKIC: return "OldTurkic";
	case UCDN_SCRIPT_KAITHI: return "Kaithi";
	case UCDN_SCRIPT_BATAK: return "Batak";
	case UCDN_SCRIPT_BRAHMI: return "Brahmi";
	case UCDN_SCRIPT_MANDAIC: return "Mandaic";
	case UCDN_SCRIPT_CHAKMA: return "Chakma";
	case UCDN_SCRIPT_MEROITIC_CURSIVE:
	case UCDN_SCRIPT_MEROITIC_HIEROGLYPHS:
		return "Meroitic";
	case UCDN_SCRIPT_MIAO: return "Miao";
	case UCDN_SCRIPT_SHARADA: return "Sharada";
	case UCDN_SCRIPT_SORA_SOMPENG: return "SoraSompeng";
	case UCDN_SCRIPT_TAKRI: return "Takri";
	case UCDN_SCRIPT_BASSA_VAH: return "BassaVah";
	case UCDN_SCRIPT_CAUCASIAN_ALBANIAN: return "CaucasianAlbanian";
	case UCDN_SCRIPT_DUPLOYAN: return "Duployan";
	case UCDN_SCRIPT_ELBASAN: return "Elbasan";
	case UCDN_SCRIPT_GRANTHA: return "Grantha";
	case UCDN_SCRIPT_KHOJKI: return "Khojki";
	case UCDN_SCRIPT_KHUDAWADI: return "Khudawadi";
	case UCDN_SCRIPT_LINEAR_A: return "LinearA";
	case UCDN_SCRIPT_MAHAJANI: return "Mahajani";
	case UCDN_SCRIPT_MANICHAEAN: return "Manichaean";
	case UCDN_SCRIPT_MENDE_KIKAKUI: return "MendeKikakui";
	case UCDN_SCRIPT_MODI: return "Modi";
	case UCDN_SCRIPT_MRO: return "Mro";
	case UCDN_SCRIPT_NABATAEAN: return "Nabataean";
	case UCDN_SCRIPT_OLD_NORTH_ARABIAN: return "OldNorthArabian";
	case UCDN_SCRIPT_OLD_PERMIC: return "OldPermic";
	case UCDN_SCRIPT_PAHAWH_HMONG: return "PahawhHmong";
	case UCDN_SCRIPT_PALMYRENE: return "Palmyrene";
	case UCDN_SCRIPT_PAU_CIN_HAU: return "PauCinHau";
	case UCDN_SCRIPT_PSALTER_PAHLAVI: return "PsalterPahlavi";
	case UCDN_SCRIPT_SIDDHAM: return "Siddham";
	case UCDN_SCRIPT_TIRHUTA: return "Tirhuta";
	case UCDN_SCRIPT_WARANG_CITI: return "WarangCiti";
	case UCDN_SCRIPT_AHOM: return "Ahom";
	case UCDN_SCRIPT_ANATOLIAN_HIEROGLYPHS: return "AnatolianHieroglyphs";
	case UCDN_SCRIPT_HATRAN: return "Hatran";
	case UCDN_SCRIPT_MULTANI: return "Multani";
	case UCDN_SCRIPT_OLD_HUNGARIAN: return "OldHungarian";
	case UCDN_SCRIPT_SIGNWRITING: return "SignWriting";
	case UCDN_SCRIPT_ADLAM: return "Adlam";
	case UCDN_SCRIPT_BHAIKSUKI: return "Bhaiksuki";
	case UCDN_SCRIPT_MARCHEN: return "Marchen";
	case UCDN_SCRIPT_NEWA: return "Newa";
	case UCDN_SCRIPT_OSAGE: return "Osage";
	case UCDN_SCRIPT_TANGUT: return "Tangut";
	case UCDN_SCRIPT_MASARAM_GONDI: return "MasaramGondi";
	case UCDN_SCRIPT_NUSHU: return "Nushu";
	case UCDN_SCRIPT_SOYOMBO: return "Soyombo";
	case UCDN_SCRIPT_ZANABAZAR_SQUARE: return "ZanabazarSquare";
	case UCDN_SCRIPT_DOGRA: return "Dogra";
	case UCDN_SCRIPT_GUNJALA_GONDI: return "GunjalaGondi";
	case UCDN_SCRIPT_HANIFI_ROHINGYA: return "HanifiRohingya";
	case UCDN_SCRIPT_MAKASAR: return "Makasar";
	case UCDN_SCRIPT_MEDEFAIDRIN: return "Medefaidrin";
	case UCDN_SCRIPT_OLD_SOGDIAN: return "OldSogdian";
	case UCDN_SCRIPT_SOGDIAN: return "Sogdian";
	case UCDN_SCRIPT_ELYMAIC: return "Elymaic";
	case UCDN_SCRIPT_NANDINAGARI: return "Nandinagari";
	case UCDN_SCRIPT_NYIAKENG_PUACHUE_HMONG: return "NyiakengPuachueHmong";
	case UCDN_SCRIPT_WANCHO: return "Wancho";
	case UCDN_SCRIPT_CHORASMIAN: return "Chorasmian";
	case UCDN_SCRIPT_DIVES_AKURU: return "DivesAkuru";
	case UCDN_SCRIPT_KHITAN_SMALL_SCRIPT: return "KhitanSmallScript";
	case UCDN_SCRIPT_YEZIDI: return "Yezidi";
	case UCDN_SCRIPT_VITHKUQI: return "Vithkuqi";
	case UCDN_SCRIPT_OLD_UYGHUR: return "OldUyghur";
	case UCDN_SCRIPT_CYPRO_MINOAN: return "CyproMinoan";
	case UCDN_SCRIPT_TANGSA: return "Tangsa";
	case UCDN_SCRIPT_TOTO: return "Toto";
	case UCDN_SCRIPT_KAWI: return "Kawi";
	case UCDN_SCRIPT_NAG_MUNDARI: return "NagMundari";
	}
}

const char *fz_lookup_script_name(fz_context *ctx, int script, int language)
{
	switch (script)
	{
	case UCDN_SCRIPT_COMMON:
	case UCDN_SCRIPT_INHERITED:
	case UCDN_SCRIPT_UNKNOWN:
		return "Common";
	case UCDN_SCRIPT_LATIN: return "Latin";
	case UCDN_SCRIPT_GREEK: return "Greek";
	case UCDN_SCRIPT_CYRILLIC: return "Cyrillic";
	case UCDN_SCRIPT_ARABIC: return "Arabic";
	default: return fz_lookup_noto_stem_from_script(ctx, script, language);
	}
}
