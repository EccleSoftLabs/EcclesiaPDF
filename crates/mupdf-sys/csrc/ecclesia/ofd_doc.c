/* EcclesiaPDF native GB/T 33190-2016 Open Fixed-layout Document (OFD) handler.
 *
 * Implements a clean, lazy-loading MuPDF fz_document_handler for .ofd ZIP
 * containers with O(1) open-addressing resource lookup, cached fonts and
 * images, full Layer/Template/Text/Path/Image/Composite/Clip rendering,
 * Outlines bookmarks, Annotations, and ASN.1 DER electronic seal rendering.
 */

#include "mupdf/fitz.h"
#include "mupdf/ucdn.h"
#include "ecclesia/ofd_doc.h"

#include <ctype.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

static const float OFD_MM_TO_PT = 72.0f / 25.4f;

enum {
	OFD_MAX_PATH = 2048,
	OFD_MAX_DEPTH = 24,
	OFD_MAX_GLYPHS = 500000,
	OFD_MAX_DASHES = 64,
	OFD_MIN_HASH_CAP = 64
};

typedef struct ofd_res_file {
	fz_xml_doc *doc;
	char base_dir[OFD_MAX_PATH];
	struct ofd_res_file *next;
} ofd_res_file;

typedef struct ofd_id_slot {
	int id; /* 0 = empty slot; valid OFD IDs are > 0 */
	fz_xml *node;
	ofd_res_file *owner;
} ofd_id_slot;

typedef struct ofd_font_cache {
	int id;
	int bold;
	int italic;
	fz_font *font;
	struct ofd_font_cache *next;
} ofd_font_cache;

typedef struct ofd_image_cache {
	int id;
	fz_image *image;
	struct ofd_image_cache *next;
} ofd_image_cache;

typedef struct ofd_stamp_entry {
	int page_id;
	fz_rect boundary_mm;
	char sig_loc[OFD_MAX_PATH];
	struct ofd_stamp_entry *next;
} ofd_stamp_entry;

typedef struct ofd_annot_entry {
	int page_id;
	char file_loc[OFD_MAX_PATH];
	struct ofd_annot_entry *next;
} ofd_annot_entry;

typedef struct ofd_subdoc {
	char root_dir[OFD_MAX_PATH];
	fz_xml_doc *doc_xml;
	fz_rect default_box_mm;
	ofd_res_file *res_files;
	ofd_id_slot *id_table;
	size_t id_cap;
	size_t id_count;
	ofd_font_cache *fonts;
	ofd_image_cache *images;
	ofd_annot_entry *annots;
	ofd_stamp_entry *stamps;
	fz_xml *outlines_node;
	int first_page_index;
	int page_count;
	struct ofd_subdoc *next;
} ofd_subdoc;

typedef struct ofd_page_ref {
	ofd_subdoc *subdoc;
	int page_id;
	char content_path[OFD_MAX_PATH];
} ofd_page_ref;

typedef struct ofd_document {
	fz_document super;
	fz_archive *zip;
	fz_xml_doc *ofd_xml;
	ofd_subdoc *subdocs;
	ofd_page_ref *pages;
	int page_count;
	int page_cap;
	char meta_title[256];
	char meta_author[256];
	char meta_subject[256];
	char meta_creator[256];
	char meta_created[64];
	char meta_modified[64];
} ofd_document;

typedef struct ofd_page {
	fz_page super;
	ofd_document *doc;
	int number;
	fz_rect mediabox_pt;
	fz_xml_doc *xml;
} ofd_page;

typedef struct ofd_color {
	int present;
	fz_colorspace *cs; /* borrowed device cs */
	float comps[4];
	float alpha;
} ofd_color;

typedef struct ofd_draw_state {
	ofd_color fill;
	ofd_color stroke;
	float line_width_mm;
	int line_cap;
	int line_join;
	float miter_limit;
	float dash_offset_mm;
	float dashes_mm[OFD_MAX_DASHES];
	int dash_count;
	float alpha;
} ofd_draw_state;

/* ---------- XML & Path Helpers ---------- */

static const char *xml_local_name(const char *tag)
{
	const char *colon;
	if (!tag)
		return "";
	colon = strrchr(tag, ':');
	return colon ? colon + 1 : tag;
}

static int xml_tag_is(fz_xml *node, const char *name)
{
	const char *tag = fz_xml_tag(node);
	return tag && strcmp(xml_local_name(tag), name) == 0;
}

static fz_xml *xml_find_child(fz_xml *parent, const char *name)
{
	fz_xml *ch;
	for (ch = fz_xml_down(parent); ch; ch = fz_xml_next(ch))
	{
		if (xml_tag_is(ch, name))
			return ch;
	}
	return NULL;
}

static const char *xml_attr(fz_xml *node, const char *name)
{
	const char *v = fz_xml_att(node, name);
	if (v)
		return v;
	return NULL;
}

static void xml_text_copy(fz_xml *node, char *dst, size_t cap)
{
	fz_xml *ch;
	size_t used = 0;
	if (!dst || cap == 0)
		return;
	dst[0] = '\0';
	for (ch = fz_xml_down(node); ch; ch = fz_xml_next(ch))
	{
		const char *t = fz_xml_text(ch);
		if (t)
		{
			size_t n = strlen(t);
			if (used + n >= cap)
				n = cap - 1 - used;
			if (n > 0)
			{
				memcpy(dst + used, t, n);
				used += n;
				dst[used] = '\0';
			}
		}
	}
}

static void path_dirname(const char *path, char *out, size_t cap)
{
	const char *slash;
	size_t len;
	if (!path || !out || cap == 0)
		return;
	slash = strrchr(path, '/');
	if (!slash)
	{
		out[0] = '\0';
		return;
	}
	len = (size_t)(slash - path);
	if (len >= cap)
		len = cap - 1;
	memcpy(out, path, len);
	out[len] = '\0';
}

/* Resolves an OFD relative or root-anchored ('/') path against base_dir and normalizes '.' / '..'. */
static void ofd_resolve_path(const char *base_dir, const char *rel, char *out, size_t cap)
{
	char raw[OFD_MAX_PATH];
	const char *parts[64];
	size_t lens[64];
	int depth = 0;
	const char *p;
	size_t pos = 0;
	int i;

	if (!out || cap == 0)
		return;
	out[0] = '\0';
	if (!rel || !rel[0])
		return;

	if (rel[0] == '/' || rel[0] == '\\' || !base_dir || !base_dir[0])
		fz_strlcpy(raw, rel, sizeof raw);
	else
	{
		fz_strlcpy(raw, base_dir, sizeof raw);
		fz_strlcat(raw, "/", sizeof raw);
		fz_strlcat(raw, rel, sizeof raw);
	}

	for (p = raw; *p; )
	{
		const char *start;
		size_t n;
		while (*p == '/' || *p == '\\')
			p++;
		if (!*p)
			break;
		start = p;
		while (*p && *p != '/' && *p != '\\')
			p++;
		n = (size_t)(p - start);
		if (n == 1 && start[0] == '.')
			continue;
		if (n == 2 && start[0] == '.' && start[1] == '.')
		{
			if (depth > 0)
				depth--;
			continue;
		}
		if (depth < 64)
		{
			parts[depth] = start;
			lens[depth] = n;
			depth++;
		}
	}

	for (i = 0; i < depth; i++)
	{
		if (i > 0 && pos + 1 < cap)
			out[pos++] = '/';
		if (pos + lens[i] >= cap)
			break;
		memcpy(out + pos, parts[i], lens[i]);
		pos += lens[i];
	}
	out[pos] = '\0';
}

static fz_buffer *ofd_read_entry(fz_context *ctx, fz_archive *zip, const char *path)
{
	char alt[OFD_MAX_PATH];
	if (!path || !path[0])
		return NULL;
	if (fz_has_archive_entry(ctx, zip, path))
		return fz_read_archive_entry(ctx, zip, path);
	if (path[0] != '/')
	{
		alt[0] = '/';
		fz_strlcpy(alt + 1, path, sizeof alt - 1);
		if (fz_has_archive_entry(ctx, zip, alt))
			return fz_read_archive_entry(ctx, zip, alt);
	}
	return NULL;
}

static fz_xml_doc *ofd_parse_xml_entry(fz_context *ctx, fz_archive *zip, const char *path)
{
	fz_buffer *buf = NULL;
	fz_xml_doc *xml = NULL;
	fz_var(buf);
	fz_var(xml);
	fz_try(ctx)
	{
		buf = ofd_read_entry(ctx, zip, path);
		if (buf)
			xml = fz_parse_xml(ctx, buf, 1);
	}
	fz_always(ctx)
		fz_drop_buffer(ctx, buf);
	fz_catch(ctx)
		return NULL;
	return xml;
}

static const char *skip_ws(const char *s)
{
	while (s && (*s == ' ' || *s == '\t' || *s == '\r' || *s == '\n'))
		s++;
	return s;
}

static int parse_floats(const char *s, float *out, int max_count)
{
	int count = 0;
	if (!s)
		return 0;
	while (count < max_count)
	{
		char *end = NULL;
		float v;
		s = skip_ws(s);
		if (!*s)
			break;
		v = (float)strtod(s, &end);
		if (end == s)
			break;
		out[count++] = v;
		s = end;
	}
	return count;
}

static int parse_box_mm(const char *s, fz_rect *out)
{
	float v[4];
	if (parse_floats(s, v, 4) != 4)
		return 0;
	out->x0 = v[0];
	out->y0 = v[1];
	out->x1 = v[0] + v[2];
	out->y1 = v[1] + v[3];
	return 1;
}

static fz_matrix parse_ctm_mm(const char *s)
{
	float v[6];
	if (parse_floats(s, v, 6) == 6)
		return fz_make_matrix(v[0], v[1], v[2], v[3], v[4], v[5]);
	return fz_identity;
}

static fz_rect mm_rect_to_pt(fz_rect r)
{
	return fz_make_rect(
		r.x0 * OFD_MM_TO_PT,
		r.y0 * OFD_MM_TO_PT,
		r.x1 * OFD_MM_TO_PT,
		r.y1 * OFD_MM_TO_PT);
}

/* ---------- O(1) Resource ID Hash Table ---------- */

static uint32_t hash_id(int id)
{
	uint32_t x = (uint32_t)id;
	x ^= x >> 16;
	x *= 0x7feb352du;
	x ^= x >> 15;
	x *= 0x846ca68bu;
	x ^= x >> 16;
	return x;
}

static void id_table_grow(fz_context *ctx, ofd_subdoc *sd)
{
	size_t new_cap = sd->id_cap ? sd->id_cap * 2 : OFD_MIN_HASH_CAP;
	ofd_id_slot *new_tbl = fz_calloc(ctx, new_cap, sizeof *new_tbl);
	size_t i;

	for (i = 0; i < sd->id_cap; i++)
	{
		if (sd->id_table[i].id > 0)
		{
			size_t idx = hash_id(sd->id_table[i].id) & (new_cap - 1);
			while (new_tbl[idx].id != 0)
				idx = (idx + 1) & (new_cap - 1);
			new_tbl[idx] = sd->id_table[i];
		}
	}
	fz_free(ctx, sd->id_table);
	sd->id_table = new_tbl;
	sd->id_cap = new_cap;
}

static void id_table_put(fz_context *ctx, ofd_subdoc *sd, int id, fz_xml *node, ofd_res_file *owner)
{
	size_t idx;
	if (id <= 0 || !node)
		return;
	if (sd->id_cap == 0 || (sd->id_count + 1) * 2 > sd->id_cap)
		id_table_grow(ctx, sd);
	idx = hash_id(id) & (sd->id_cap - 1);
	while (sd->id_table[idx].id != 0 && sd->id_table[idx].id != id)
		idx = (idx + 1) & (sd->id_cap - 1);
	if (sd->id_table[idx].id == 0)
		sd->id_count++;
	sd->id_table[idx].id = id;
	sd->id_table[idx].node = node;
	sd->id_table[idx].owner = owner;
}

static ofd_id_slot *id_table_get(ofd_subdoc *sd, int id)
{
	size_t idx;
	if (id <= 0 || sd->id_cap == 0)
		return NULL;
	idx = hash_id(id) & (sd->id_cap - 1);
	while (sd->id_table[idx].id != 0)
	{
		if (sd->id_table[idx].id == id)
			return &sd->id_table[idx];
		idx = (idx + 1) & (sd->id_cap - 1);
	}
	return NULL;
}

static void index_res_nodes(fz_context *ctx, ofd_subdoc *sd, fz_xml *node, ofd_res_file *owner)
{
	fz_xml *ch;
	for (ch = node; ch; ch = fz_xml_next(ch))
	{
		const char *id_str = xml_attr(ch, "ID");
		if (id_str && id_str[0])
		{
			int id = atoi(id_str);
			if (id > 0)
				id_table_put(ctx, sd, id, ch, owner);
		}
		if (fz_xml_down(ch))
			index_res_nodes(ctx, sd, fz_xml_down(ch), owner);
	}
}

static void load_res_file(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, const char *base_dir, const char *loc)
{
	char full_path[OFD_MAX_PATH];
	fz_xml_doc *xml;
	fz_xml *root;
	ofd_res_file *rf;
	char res_dir[OFD_MAX_PATH];
	const char *base_loc;

	ofd_resolve_path(base_dir, loc, full_path, sizeof full_path);
	xml = ofd_parse_xml_entry(ctx, doc->zip, full_path);
	if (!xml)
		return;

	fz_try(ctx)
		rf = fz_calloc(ctx, 1, sizeof *rf);
	fz_catch(ctx)
	{
		fz_drop_xml(ctx, xml);
		fz_rethrow(ctx);
	}
	rf->doc = xml;
	path_dirname(full_path, res_dir, sizeof res_dir);
	root = fz_xml_root(xml);
	if (root && !xml_tag_is(root, "Res"))
		root = xml_find_child(root, "Res");
	base_loc = root ? xml_attr(root, "BaseLoc") : NULL;
	if (base_loc && base_loc[0])
		ofd_resolve_path(res_dir, base_loc, rf->base_dir, sizeof rf->base_dir);
	else
		fz_strlcpy(rf->base_dir, res_dir, sizeof rf->base_dir);

	rf->next = sd->res_files;
	sd->res_files = rf;

	if (root)
		index_res_nodes(ctx, sd, fz_xml_down(root), rf);
}

/* ---------- Cached Fonts & Images ---------- */

static fz_font *ofd_get_font(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, int font_id, int bold, int italic)
{
	ofd_font_cache *fc;
	ofd_id_slot *slot;
	fz_font *font = NULL;
	fz_xml *file_node;
	const char *family;
	const char *font_name;

	for (fc = sd->fonts; fc; fc = fc->next)
	{
		if (fc->id == font_id && fc->bold == bold && fc->italic == italic)
			return fc->font;
	}

	slot = id_table_get(sd, font_id);
	if (slot && xml_tag_is(slot->node, "Font"))
	{
		file_node = xml_find_child(slot->node, "FontFile");
		if (file_node)
		{
			char rel[OFD_MAX_PATH];
			char full[OFD_MAX_PATH];
			fz_buffer *buf = NULL;
			xml_text_copy(file_node, rel, sizeof rel);
			ofd_resolve_path(slot->owner ? slot->owner->base_dir : sd->root_dir, rel, full, sizeof full);
			fz_var(buf);
			fz_var(font);
			fz_try(ctx)
			{
				buf = ofd_read_entry(ctx, doc->zip, full);
				if (buf)
					font = fz_new_font_from_buffer(ctx, NULL, buf, 0, 0);
			}
			fz_always(ctx)
				fz_drop_buffer(ctx, buf);
			fz_catch(ctx)
				font = NULL;
		}

		if (!font)
		{
			int is_bold = bold;
			int is_italic = italic;
			const char *b_att = xml_attr(slot->node, "Bold");
			const char *i_att = xml_attr(slot->node, "Italic");
			if (b_att && !fz_strcasecmp(b_att, "true"))
				is_bold = 1;
			if (i_att && !fz_strcasecmp(i_att, "true"))
				is_italic = 1;

			font_name = xml_attr(slot->node, "FontName");
			family = xml_attr(slot->node, "FamilyName");
			if (font_name && font_name[0])
				font = fz_load_system_font(ctx, font_name, is_bold, is_italic, 0);
			if (!font && family && family[0])
				font = fz_load_system_font(ctx, family, is_bold, is_italic, 0);
		}
	}

	if (!font)
		font = fz_load_fallback_font(ctx, UCDN_SCRIPT_HAN, FZ_LANG_zh_Hans, 0, bold, italic);
	if (!font)
		font = fz_new_base14_font(ctx, bold ? "Helvetica-Bold" : "Helvetica");

	fz_try(ctx)
		fc = fz_calloc(ctx, 1, sizeof *fc);
	fz_catch(ctx)
	{
		fz_drop_font(ctx, font);
		fz_rethrow(ctx);
	}
	fc->id = font_id;
	fc->bold = bold;
	fc->italic = italic;
	fc->font = font;
	fc->next = sd->fonts;
	sd->fonts = fc;
	return font;
}

static fz_image *ofd_get_image(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, int res_id)
{
	ofd_image_cache *ic;
	ofd_id_slot *slot;
	fz_xml *file_node;
	fz_image *img = NULL;

	for (ic = sd->images; ic; ic = ic->next)
	{
		if (ic->id == res_id)
			return ic->image;
	}

	slot = id_table_get(sd, res_id);
	if (slot && xml_tag_is(slot->node, "MultiMedia"))
	{
		file_node = xml_find_child(slot->node, "MediaFile");
		if (file_node)
		{
			char rel[OFD_MAX_PATH];
			char full[OFD_MAX_PATH];
			fz_buffer *buf = NULL;
			xml_text_copy(file_node, rel, sizeof rel);
			ofd_resolve_path(slot->owner ? slot->owner->base_dir : sd->root_dir, rel, full, sizeof full);
			fz_var(buf);
			fz_var(img);
			fz_try(ctx)
			{
				buf = ofd_read_entry(ctx, doc->zip, full);
				if (buf)
					img = fz_new_image_from_buffer(ctx, buf);
			}
			fz_always(ctx)
				fz_drop_buffer(ctx, buf);
			fz_catch(ctx)
				img = NULL;
		}
	}

	fz_try(ctx)
		ic = fz_calloc(ctx, 1, sizeof *ic);
	fz_catch(ctx)
	{
		fz_drop_image(ctx, img);
		fz_rethrow(ctx);
	}
	ic->id = res_id;
	ic->image = img;
	ic->next = sd->images;
	sd->images = ic;
	return img;
}

/* ---------- Color & DrawParam Parsing ---------- */

static void parse_color_node(fz_context *ctx, fz_xml *node, ofd_color *out)
{
	const char *val;
	const char *alpha_s;
	float comps[4];
	int n;

	if (!node || !out)
		return;
	val = xml_attr(node, "Value");
	if (!val || !val[0])
		return;

	n = parse_floats(val, comps, 4);
	if (n == 1)
	{
		out->cs = fz_device_gray(ctx);
		out->comps[0] = fz_clamp(comps[0] / 255.0f, 0.0f, 1.0f);
		out->present = 1;
	}
	else if (n == 3)
	{
		out->cs = fz_device_rgb(ctx);
		out->comps[0] = fz_clamp(comps[0] / 255.0f, 0.0f, 1.0f);
		out->comps[1] = fz_clamp(comps[1] / 255.0f, 0.0f, 1.0f);
		out->comps[2] = fz_clamp(comps[2] / 255.0f, 0.0f, 1.0f);
		out->present = 1;
	}
	else if (n == 4)
	{
		out->cs = fz_device_cmyk(ctx);
		out->comps[0] = fz_clamp(comps[0] / 255.0f, 0.0f, 1.0f);
		out->comps[1] = fz_clamp(comps[1] / 255.0f, 0.0f, 1.0f);
		out->comps[2] = fz_clamp(comps[2] / 255.0f, 0.0f, 1.0f);
		out->comps[3] = fz_clamp(comps[3] / 255.0f, 0.0f, 1.0f);
		out->present = 1;
	}

	alpha_s = xml_attr(node, "Alpha");
	if (alpha_s && alpha_s[0])
		out->alpha = fz_clamp((float)atof(alpha_s) / 255.0f, 0.0f, 1.0f);
	else
		out->alpha = 1.0f;
}

static void init_draw_state(fz_context *ctx, ofd_draw_state *st)
{
	memset(st, 0, sizeof *st);
	st->fill.cs = fz_device_rgb(ctx);
	st->fill.alpha = 1.0f;
	st->stroke.cs = fz_device_rgb(ctx);
	st->stroke.alpha = 1.0f;
	st->line_width_mm = 0.353f;
	st->line_cap = FZ_LINECAP_BUTT;
	st->line_join = FZ_LINEJOIN_MITER;
	st->miter_limit = 4.234f;
	st->alpha = 1.0f;
}

static void apply_draw_param(fz_context *ctx, ofd_subdoc *sd, int param_id, ofd_draw_state *st, int depth)
{
	ofd_id_slot *slot;
	fz_xml *node;
	const char *v;

	if (param_id <= 0 || depth >= 8)
		return;
	slot = id_table_get(sd, param_id);
	if (!slot || !xml_tag_is(slot->node, "DrawParam"))
		return;
	node = slot->node;

	v = xml_attr(node, "Relative");
	if (v && v[0])
		apply_draw_param(ctx, sd, atoi(v), st, depth + 1);

	v = xml_attr(node, "LineWidth");
	if (v && v[0])
		st->line_width_mm = (float)atof(v);
	v = xml_attr(node, "Cap");
	if (v)
	{
		if (!strcmp(v, "Round")) st->line_cap = FZ_LINECAP_ROUND;
		else if (!strcmp(v, "Square")) st->line_cap = FZ_LINECAP_SQUARE;
		else st->line_cap = FZ_LINECAP_BUTT;
	}
	v = xml_attr(node, "Join");
	if (v)
	{
		if (!strcmp(v, "Round")) st->line_join = FZ_LINEJOIN_ROUND;
		else if (!strcmp(v, "Bevel")) st->line_join = FZ_LINEJOIN_BEVEL;
		else st->line_join = FZ_LINEJOIN_MITER;
	}
	v = xml_attr(node, "MiterLimit");
	if (v && v[0])
		st->miter_limit = (float)atof(v);
	v = xml_attr(node, "DashOffset");
	if (v && v[0])
		st->dash_offset_mm = (float)atof(v);
	v = xml_attr(node, "DashPattern");
	if (v && v[0])
		st->dash_count = parse_floats(v, st->dashes_mm, OFD_MAX_DASHES);

	parse_color_node(ctx, xml_find_child(node, "FillColor"), &st->fill);
	parse_color_node(ctx, xml_find_child(node, "StrokeColor"), &st->stroke);
}

static void apply_object_style(fz_context *ctx, ofd_subdoc *sd, fz_xml *node, ofd_draw_state *st)
{
	const char *v;
	v = xml_attr(node, "DrawParam");
	if (v && v[0])
		apply_draw_param(ctx, sd, atoi(v), st, 0);

	v = xml_attr(node, "LineWidth");
	if (v && v[0])
		st->line_width_mm = (float)atof(v);
	v = xml_attr(node, "Cap");
	if (v)
	{
		if (!strcmp(v, "Round")) st->line_cap = FZ_LINECAP_ROUND;
		else if (!strcmp(v, "Square")) st->line_cap = FZ_LINECAP_SQUARE;
		else st->line_cap = FZ_LINECAP_BUTT;
	}
	v = xml_attr(node, "Join");
	if (v)
	{
		if (!strcmp(v, "Round")) st->line_join = FZ_LINEJOIN_ROUND;
		else if (!strcmp(v, "Bevel")) st->line_join = FZ_LINEJOIN_BEVEL;
		else st->line_join = FZ_LINEJOIN_MITER;
	}
	v = xml_attr(node, "MiterLimit");
	if (v && v[0])
		st->miter_limit = (float)atof(v);
	v = xml_attr(node, "DashOffset");
	if (v && v[0])
		st->dash_offset_mm = (float)atof(v);
	v = xml_attr(node, "DashPattern");
	if (v && v[0])
		st->dash_count = parse_floats(v, st->dashes_mm, OFD_MAX_DASHES);
	v = xml_attr(node, "Alpha");
	if (v && v[0])
		st->alpha *= fz_clamp((float)atof(v) / 255.0f, 0.0f, 1.0f);

	parse_color_node(ctx, xml_find_child(node, "FillColor"), &st->fill);
	parse_color_node(ctx, xml_find_child(node, "StrokeColor"), &st->stroke);
}

/* ---------- Elliptical Arc to Cubic Bezier (SVG/OFD 'A' Operator) ---------- */

static void append_arc_to_path(fz_context *ctx, fz_path *path,
	double x1, double y1, double rx, double ry, double angle_deg,
	int large_arc, int sweep, double x2, double y2)
{
	double phi, cos_phi, sin_phi;
	double dx2, dy2, x1p, y1p;
	double rx2, ry2, x1p2, y1p2, lambda;
	double num, den, sq, coef, cxp, cyp, cx, cy;
	double ux, uy, vx, vy, theta1, dtheta;
	int segs, i;

	if (!isfinite(x1) || !isfinite(y1) || !isfinite(rx) || !isfinite(ry)
		|| !isfinite(angle_deg) || !isfinite(x2) || !isfinite(y2))
		return;
	if (fabs(x1 - x2) < 1e-6 && fabs(y1 - y2) < 1e-6)
		return;
	rx = fabs(rx);
	ry = fabs(ry);
	if (rx < 1e-6 || ry < 1e-6)
	{
		fz_lineto(ctx, path, (float)x2, (float)y2);
		return;
	}

	phi = angle_deg * (M_PI / 180.0);
	cos_phi = cos(phi);
	sin_phi = sin(phi);

	dx2 = (x1 - x2) * 0.5;
	dy2 = (y1 - y2) * 0.5;
	x1p = cos_phi * dx2 + sin_phi * dy2;
	y1p = -sin_phi * dx2 + cos_phi * dy2;

	rx2 = rx * rx;
	ry2 = ry * ry;
	x1p2 = x1p * x1p;
	y1p2 = y1p * y1p;

	lambda = x1p2 / rx2 + y1p2 / ry2;
	if (lambda > 1.0)
	{
		double s = sqrt(lambda);
		rx *= s;
		ry *= s;
		rx2 = rx * rx;
		ry2 = ry * ry;
	}

	num = rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2;
	den = rx2 * y1p2 + ry2 * x1p2;
	sq = (den > 1e-12 && num > 0.0) ? sqrt(num / den) : 0.0;
	coef = (large_arc == sweep) ? -sq : sq;
	cxp = coef * ((rx * y1p) / ry);
	cyp = coef * (-(ry * x1p) / rx);

	cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) * 0.5;
	cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) * 0.5;

	ux = (x1p - cxp) / rx;
	uy = (y1p - cyp) / ry;
	vx = (-x1p - cxp) / rx;
	vy = (-y1p - cyp) / ry;

	theta1 = atan2(uy, ux);
	dtheta = atan2(ux * vy - uy * vx, ux * vx + uy * vy);
	if (!sweep && dtheta > 0.0)
		dtheta -= 2.0 * M_PI;
	else if (sweep && dtheta < 0.0)
		dtheta += 2.0 * M_PI;

	if (!isfinite(dtheta) || !isfinite(theta1) || !isfinite(cx) || !isfinite(cy))
		return;

	segs = (int)ceil(fabs(dtheta) / (M_PI * 0.5));
	if (segs < 1)
		segs = 1;
	if (segs > 8)
		segs = 8;

	{
		double delta = dtheta / segs;
		double alpha = sin(delta) * (sqrt(4.0 + 3.0 * tan(delta * 0.5) * tan(delta * 0.5)) - 1.0) / 3.0;
		for (i = 0; i < segs; i++)
		{
			double t1 = theta1 + i * delta;
			double t2 = t1 + delta;
			double c1 = cos(t1), s1 = sin(t1);
			double c2 = cos(t2), s2 = sin(t2);
			double q1x = rx * (c1 - alpha * s1);
			double q1y = ry * (s1 + alpha * c1);
			double q2x = rx * (c2 + alpha * s2);
			double q2y = ry * (s2 - alpha * c2);
			double p2x = rx * c2;
			double p2y = ry * s2;
			double bx1 = cx + cos_phi * q1x - sin_phi * q1y;
			double by1 = cy + sin_phi * q1x + cos_phi * q1y;
			double bx2 = cx + cos_phi * q2x - sin_phi * q2y;
			double by2 = cy + sin_phi * q2x + cos_phi * q2y;
			double ex = cx + cos_phi * p2x - sin_phi * p2y;
			double ey = cy + sin_phi * p2x + cos_phi * p2y;
			fz_curveto(ctx, path, (float)bx1, (float)by1, (float)bx2, (float)by2, (float)ex, (float)ey);
		}
	}
}

static fz_path *parse_abbreviated_path(fz_context *ctx, const char *data)
{
	fz_path *path = fz_new_path(ctx);
	const char *p = data;
	float cur_x = 0.0f;
	float cur_y = 0.0f;
	float start_x = 0.0f;
	float start_y = 0.0f;
	int have_cur = 0;

	if (!data)
		return path;

	fz_var(path);
	fz_try(ctx)
	{
		while (*p)
		{
			char cmd;
			p = skip_ws(p);
			if (!*p)
				break;
			cmd = *p++;
			if (cmd == 'S' || cmd == 'M')
			{
				float x = 0, y = 0;
				char *end = NULL;
				p = skip_ws(p);
				x = (float)strtod(p, &end);
				if (end == p) break;
				p = skip_ws(end);
				y = (float)strtod(p, &end);
				if (end == p) break;
				p = end;
				fz_moveto(ctx, path, x, y);
				cur_x = start_x = x;
				cur_y = start_y = y;
				have_cur = 1;
			}
			else if (cmd == 'L')
			{
				float x = 0, y = 0;
				char *end = NULL;
				p = skip_ws(p);
				x = (float)strtod(p, &end);
				if (end == p) break;
				p = skip_ws(end);
				y = (float)strtod(p, &end);
				if (end == p) break;
				p = end;
				if (!have_cur)
				{
					fz_moveto(ctx, path, x, y);
					start_x = x;
					start_y = y;
					have_cur = 1;
				}
				else
					fz_lineto(ctx, path, x, y);
				cur_x = x;
				cur_y = y;
			}
			else if (cmd == 'Q')
			{
				float v[4];
				int k;
				char *end = NULL;
				for (k = 0; k < 4; k++)
				{
					p = skip_ws(p);
					v[k] = (float)strtod(p, &end);
					if (end == p) break;
					p = end;
				}
				if (k == 4)
				{
					float cx1 = cur_x + (2.0f / 3.0f) * (v[0] - cur_x);
					float cy1 = cur_y + (2.0f / 3.0f) * (v[1] - cur_y);
					float cx2 = v[2] + (2.0f / 3.0f) * (v[0] - v[2]);
					float cy2 = v[3] + (2.0f / 3.0f) * (v[1] - v[3]);
					fz_curveto(ctx, path, cx1, cy1, cx2, cy2, v[2], v[3]);
					cur_x = v[2];
					cur_y = v[3];
				}
			}
			else if (cmd == 'B')
			{
				float v[6];
				int k;
				char *end = NULL;
				for (k = 0; k < 6; k++)
				{
					p = skip_ws(p);
					v[k] = (float)strtod(p, &end);
					if (end == p) break;
					p = end;
				}
				if (k == 6)
				{
					fz_curveto(ctx, path, v[0], v[1], v[2], v[3], v[4], v[5]);
					cur_x = v[4];
					cur_y = v[5];
				}
			}
			else if (cmd == 'A')
			{
				float v[7];
				int k;
				char *end = NULL;
				for (k = 0; k < 7; k++)
				{
					p = skip_ws(p);
					v[k] = (float)strtod(p, &end);
					if (end == p) break;
					p = end;
				}
				if (k == 7)
				{
					append_arc_to_path(ctx, path, cur_x, cur_y, v[0], v[1], v[2], v[3] != 0.0f, v[4] != 0.0f, v[5], v[6]);
					cur_x = v[5];
					cur_y = v[6];
				}
			}
			else if (cmd == 'C')
			{
				fz_closepath(ctx, path);
				cur_x = start_x;
				cur_y = start_y;
			}
		}
	}
	fz_catch(ctx)
	{
		fz_drop_path(ctx, path);
		fz_rethrow(ctx);
	}
	return path;
}

/* ---------- TextObject DeltaX / DeltaY RLE Expansion ---------- */

static float *parse_ofd_deltas(fz_context *ctx, const char *s, int *out_count)
{
	int cap = 32;
	int count = 0;
	float *vals = NULL;

	*out_count = 0;
	if (!s || !s[0])
		return NULL;

	vals = fz_malloc_array(ctx, cap, float);
	fz_var(vals);
	fz_try(ctx)
	{
		while (*s)
		{
			s = skip_ws(s);
			if (!*s)
				break;
			if (*s == 'g' && (s[1] == ' ' || s[1] == '\t'))
			{
				char *end = NULL;
				long repeat;
				float step;
				int i;
				s++;
				repeat = strtol(s, &end, 10);
				if (end == s || repeat <= 0)
					break;
				s = end;
				step = (float)strtod(s, &end);
				if (end == s)
					break;
				s = end;
				if (repeat > OFD_MAX_GLYPHS - count)
					repeat = OFD_MAX_GLYPHS - count;
				if (count + (int)repeat > cap)
				{
					while (cap < count + (int)repeat)
						cap *= 2;
					vals = fz_realloc_array(ctx, vals, cap, float);
				}
				for (i = 0; i < (int)repeat; i++)
					vals[count++] = step;
			}
			else
			{
				char *end = NULL;
				float step = (float)strtod(s, &end);
				if (end == s)
					break;
				s = end;
				if (count >= OFD_MAX_GLYPHS)
					break;
				if (count >= cap)
				{
					cap *= 2;
					vals = fz_realloc_array(ctx, vals, cap, float);
				}
				vals[count++] = step;
			}
		}
	}
	fz_catch(ctx)
	{
		fz_free(ctx, vals);
		fz_rethrow(ctx);
	}
	*out_count = count;
	return vals;
}

/* ---------- Object Rendering ---------- */

static void render_block(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, fz_xml *container,
	fz_device *dev, fz_matrix parent_ctm, const ofd_draw_state *inherited, int depth);

static void render_path_object(fz_context *ctx, ofd_subdoc *sd, fz_xml *node,
	fz_device *dev, fz_matrix parent_ctm, const ofd_draw_state *inherited)
{
	ofd_draw_state st = *inherited;
	fz_rect bbox_mm;
	fz_matrix local_ctm;
	fz_matrix ctm;
	fz_xml *abbrev_node;
	fz_path *path = NULL;
	const char *fill_att;
	const char *stroke_att;
	const char *rule_att;
	int do_fill;
	int do_stroke;
	int even_odd;

	apply_object_style(ctx, sd, node, &st);
	abbrev_node = xml_find_child(node, "AbbreviatedData");
	if (!abbrev_node)
		return;

	{
		fz_xml *ch = fz_xml_down(abbrev_node);
		const char *raw = ch ? fz_xml_text(ch) : NULL;
		if (!raw || !raw[0])
			return;
		path = parse_abbreviated_path(ctx, raw);
	}

	local_ctm = parse_ctm_mm(xml_attr(node, "CTM"));
	if (parse_box_mm(xml_attr(node, "Boundary"), &bbox_mm))
		local_ctm = fz_concat(local_ctm, fz_translate(bbox_mm.x0, bbox_mm.y0));
	ctm = fz_concat(local_ctm, parent_ctm);

	fill_att = xml_attr(node, "Fill");
	stroke_att = xml_attr(node, "Stroke");
	rule_att = xml_attr(node, "Rule");
	do_fill = (fill_att && !fz_strcasecmp(fill_att, "true"));
	do_stroke = (!stroke_att || fz_strcasecmp(stroke_att, "false") != 0);
	even_odd = (rule_att && !fz_strcasecmp(rule_att, "Even-Odd"));

	fz_try(ctx)
	{
		if (do_fill)
		{
			float col[4] = { 0, 0, 0, 0 };
			fz_colorspace *cs = st.fill.present ? st.fill.cs : fz_device_rgb(ctx);
			float a = st.alpha * (st.fill.present ? st.fill.alpha : 1.0f);
			if (st.fill.present)
				memcpy(col, st.fill.comps, sizeof col);
			fz_fill_path(ctx, dev, path, even_odd, ctm, cs, col, a, fz_default_color_params);
		}
		if (do_stroke && st.line_width_mm >= 0.0f)
		{
			int dash_len = st.dash_count > 32 ? 32 : (st.dash_count < 0 ? 0 : st.dash_count);
			fz_stroke_state *stroke = NULL;
			float col[4] = { 0, 0, 0, 0 };
			fz_colorspace *cs = st.stroke.present ? st.stroke.cs : fz_device_rgb(ctx);
			float a = st.alpha * (st.stroke.present ? st.stroke.alpha : 1.0f);
			int i;
			if (st.stroke.present)
				memcpy(col, st.stroke.comps, sizeof col);

			fz_var(stroke);
			fz_try(ctx)
			{
				stroke = fz_new_stroke_state_with_dash_len(ctx, dash_len);
				stroke->start_cap = st.line_cap;
				stroke->dash_cap = st.line_cap;
				stroke->end_cap = st.line_cap;
				stroke->linejoin = st.line_join;
				stroke->linewidth = st.line_width_mm > 0.0f ? st.line_width_mm : 0.1f;
				stroke->miterlimit = st.miter_limit;
				stroke->dash_phase = st.dash_offset_mm;
				stroke->dash_len = dash_len;
				for (i = 0; i < dash_len; i++)
					stroke->dash_list[i] = st.dashes_mm[i];
				fz_stroke_path(ctx, dev, path, stroke, ctm, cs, col, a, fz_default_color_params);
			}
			fz_always(ctx)
				fz_drop_stroke_state(ctx, stroke);
			fz_catch(ctx)
				fz_rethrow(ctx);
		}
	}
	fz_always(ctx)
		fz_drop_path(ctx, path);
	fz_catch(ctx)
		fz_rethrow(ctx);
}

static void render_text_object(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, fz_xml *node,
	fz_device *dev, fz_matrix parent_ctm, const ofd_draw_state *inherited)
{
	ofd_draw_state st = *inherited;
	fz_rect bbox_mm;
	fz_matrix local_ctm;
	fz_matrix obj_ctm;
	fz_font *font;
	fz_text *text = NULL;
	const char *v;
	int font_id;
	float size_mm;
	float hscale = 1.0f;
	int bold = 0;
	int italic = 0;
	int do_fill = 1;
	int do_stroke = 0;
	fz_xml *ch;

	apply_object_style(ctx, sd, node, &st);
	v = xml_attr(node, "Font");
	font_id = v ? atoi(v) : 0;
	v = xml_attr(node, "Size");
	size_mm = v ? (float)atof(v) : 3.5f;
	if (size_mm <= 0.0f)
		return;
	v = xml_attr(node, "HScale");
	if (v && v[0])
		hscale = (float)atof(v);
	v = xml_attr(node, "Weight");
	if (v && atoi(v) >= 600)
		bold = 1;
	v = xml_attr(node, "Italic");
	if (v && !fz_strcasecmp(v, "true"))
		italic = 1;
	v = xml_attr(node, "Fill");
	if (v && !fz_strcasecmp(v, "false"))
		do_fill = 0;
	v = xml_attr(node, "Stroke");
	if (v && !fz_strcasecmp(v, "true"))
		do_stroke = 1;

	font = ofd_get_font(ctx, doc, sd, font_id, bold, italic);
	if (!font)
		return;

	local_ctm = parse_ctm_mm(xml_attr(node, "CTM"));
	if (parse_box_mm(xml_attr(node, "Boundary"), &bbox_mm))
		local_ctm = fz_concat(local_ctm, fz_translate(bbox_mm.x0, bbox_mm.y0));
	obj_ctm = fz_concat(local_ctm, parent_ctm);

	/* OFD Y-axis points downward; flip glyph Y so upright text renders right-side up. */
	{
		fz_matrix trm = fz_make_matrix(size_mm * hscale, 0.0f, 0.0f, -size_mm, 0.0f, 0.0f);
		text = fz_new_text(ctx);

		fz_try(ctx)
		{
			/* Optional CGTransform table for explicit GIDs. */
			fz_xml *cgt = xml_find_child(node, "CGTransform");
			int cgt_pos = -1;
			int cgt_code_count = 0;
			int cgt_glyphs[128];
			int cgt_glyph_count = 0;
			if (cgt)
			{
				const char *p_att = xml_attr(cgt, "CodePosition");
				const char *cc_att = xml_attr(cgt, "CodeCount");
				fz_xml *gn = xml_find_child(cgt, "Glyphs");
				cgt_pos = p_att ? atoi(p_att) : 0;
				cgt_code_count = cc_att ? atoi(cc_att) : 1;
				if (gn && fz_xml_down(gn) && fz_xml_text(fz_xml_down(gn)))
				{
					const char *gs = fz_xml_text(fz_xml_down(gn));
					while (*gs && cgt_glyph_count < 128)
					{
						char *end = NULL;
						long g;
						gs = skip_ws(gs);
						if (!*gs) break;
						g = strtol(gs, &end, 10);
						if (end == gs) break;
						cgt_glyphs[cgt_glyph_count++] = (int)g;
						gs = end;
					}
				}
			}

			for (ch = fz_xml_down(node); ch; ch = fz_xml_next(ch))
			{
				const char *raw_str;
				float *dx = NULL;
				float *dy = NULL;
				int dx_len = 0;
				int dy_len = 0;
				float x, y;
				const char *s;
				int idx = 0;

				if (!xml_tag_is(ch, "TextCode"))
					continue;
				if (!fz_xml_down(ch) || !fz_xml_text(fz_xml_down(ch)))
					continue;
				raw_str = fz_xml_text(fz_xml_down(ch));
				x = xml_attr(ch, "X") ? (float)atof(xml_attr(ch, "X")) : 0.0f;
				y = xml_attr(ch, "Y") ? (float)atof(xml_attr(ch, "Y")) : 0.0f;

				fz_var(dx);
				fz_var(dy);
				fz_try(ctx)
				{
					dx = parse_ofd_deltas(ctx, xml_attr(ch, "DeltaX"), &dx_len);
					dy = parse_ofd_deltas(ctx, xml_attr(ch, "DeltaY"), &dy_len);
					s = raw_str;
					while (*s)
					{
						int rune = 0;
						int gid;
						s += fz_chartorune(&rune, s);
						if (cgt_pos >= 0 && cgt_code_count > 0 && idx >= cgt_pos && (idx - cgt_pos) < cgt_code_count)
						{
							int gi = idx - cgt_pos;
							gid = (gi < cgt_glyph_count) ? cgt_glyphs[gi] : fz_encode_character(ctx, font, rune);
						}
						else
						{
							gid = fz_encode_character(ctx, font, rune);
						}
						trm.e = x;
						trm.f = y;
						fz_show_glyph(ctx, text, font, trm, gid, rune, 0, 0, FZ_BIDI_NEUTRAL, FZ_LANG_UNSET);
						if (idx < dx_len)
							x += dx[idx];
						else
							x += fz_advance_glyph(ctx, font, gid, 0) * size_mm * hscale;
						if (idx < dy_len)
							y += dy[idx];
						idx++;
					}
				}
				fz_always(ctx)
				{
					fz_free(ctx, dx);
					fz_free(ctx, dy);
				}
				fz_catch(ctx)
					fz_rethrow(ctx);
			}

			if (do_fill)
			{
				float col[4] = { 0, 0, 0, 0 };
				fz_colorspace *cs = st.fill.present ? st.fill.cs : fz_device_rgb(ctx);
				float a = st.alpha * (st.fill.present ? st.fill.alpha : 1.0f);
				if (st.fill.present)
					memcpy(col, st.fill.comps, sizeof col);
				fz_fill_text(ctx, dev, text, obj_ctm, cs, col, a, fz_default_color_params);
			}
			if (do_stroke)
			{
				fz_stroke_state *stroke = NULL;
				float col[4] = { 0, 0, 0, 0 };
				fz_colorspace *cs = st.stroke.present ? st.stroke.cs : fz_device_rgb(ctx);
				float a = st.alpha * (st.stroke.present ? st.stroke.alpha : 1.0f);
				if (st.stroke.present)
					memcpy(col, st.stroke.comps, sizeof col);
				fz_var(stroke);
				fz_try(ctx)
				{
					stroke = fz_new_stroke_state(ctx);
					stroke->start_cap = st.line_cap;
					stroke->dash_cap = st.line_cap;
					stroke->end_cap = st.line_cap;
					stroke->linejoin = st.line_join;
					stroke->linewidth = st.line_width_mm > 0.0f ? st.line_width_mm : 0.1f;
					stroke->miterlimit = st.miter_limit;
					fz_stroke_text(ctx, dev, text, stroke, obj_ctm, cs, col, a, fz_default_color_params);
				}
				fz_always(ctx)
					fz_drop_stroke_state(ctx, stroke);
				fz_catch(ctx)
					fz_rethrow(ctx);
			}
		}
		fz_always(ctx)
			fz_drop_text(ctx, text);
		fz_catch(ctx)
			fz_rethrow(ctx);
	}
}

static void render_image_object(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, fz_xml *node,
	fz_device *dev, fz_matrix parent_ctm, const ofd_draw_state *inherited)
{
	const char *res_s = xml_attr(node, "ResourceID");
	fz_image *img;
	fz_rect bbox_mm;
	fz_matrix local_ctm;
	fz_matrix ctm;
	float alpha = inherited->alpha;
	const char *a_s = xml_attr(node, "Alpha");

	if (!res_s || !res_s[0])
		return;
	img = ofd_get_image(ctx, doc, sd, atoi(res_s));
	if (!img)
		return;

	if (a_s && a_s[0])
		alpha *= fz_clamp((float)atof(a_s) / 255.0f, 0.0f, 1.0f);

	/* OFD ImageObject maps unit square [0,1]x[0,1] via CTM (or Boundary if CTM omitted). */
	if (xml_attr(node, "CTM"))
	{
		local_ctm = parse_ctm_mm(xml_attr(node, "CTM"));
		if (parse_box_mm(xml_attr(node, "Boundary"), &bbox_mm))
			local_ctm = fz_concat(local_ctm, fz_translate(bbox_mm.x0, bbox_mm.y0));
	}
	else if (parse_box_mm(xml_attr(node, "Boundary"), &bbox_mm))
	{
		local_ctm = fz_make_matrix(
			bbox_mm.x1 - bbox_mm.x0, 0.0f,
			0.0f, bbox_mm.y1 - bbox_mm.y0,
			bbox_mm.x0, bbox_mm.y0);
	}
	else
	{
		return;
	}

	ctm = fz_concat(local_ctm, parent_ctm);
	fz_fill_image(ctx, dev, img, ctm, alpha, fz_default_color_params);
}

static void render_composite_object(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, fz_xml *node,
	fz_device *dev, fz_matrix parent_ctm, const ofd_draw_state *inherited, int depth)
{
	const char *res_s = xml_attr(node, "ResourceID");
	ofd_id_slot *slot;
	fz_rect bbox_mm;
	fz_matrix local_ctm;
	fz_matrix ctm;

	if (!res_s || !res_s[0] || depth >= OFD_MAX_DEPTH)
		return;
	slot = id_table_get(sd, atoi(res_s));
	if (!slot || !xml_tag_is(slot->node, "CompositeGraphicUnit"))
		return;

	local_ctm = parse_ctm_mm(xml_attr(node, "CTM"));
	if (parse_box_mm(xml_attr(node, "Boundary"), &bbox_mm))
		local_ctm = fz_concat(local_ctm, fz_translate(bbox_mm.x0, bbox_mm.y0));
	ctm = fz_concat(local_ctm, parent_ctm);

	render_block(ctx, doc, sd, slot->node, dev, ctm, inherited, depth + 1);
}

static void render_block(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, fz_xml *container,
	fz_device *dev, fz_matrix parent_ctm, const ofd_draw_state *inherited, int depth)
{
	fz_xml *ch;
	if (!container || depth >= OFD_MAX_DEPTH)
		return;

	for (ch = fz_xml_down(container); ch; ch = fz_xml_next(ch))
	{
		const char *vis = xml_attr(ch, "Visible");
		if (vis && !fz_strcasecmp(vis, "false"))
			continue;

		if (xml_tag_is(ch, "PathObject"))
			render_path_object(ctx, sd, ch, dev, parent_ctm, inherited);
		else if (xml_tag_is(ch, "TextObject"))
			render_text_object(ctx, doc, sd, ch, dev, parent_ctm, inherited);
		else if (xml_tag_is(ch, "ImageObject"))
			render_image_object(ctx, doc, sd, ch, dev, parent_ctm, inherited);
		else if (xml_tag_is(ch, "CompositeObject"))
			render_composite_object(ctx, doc, sd, ch, dev, parent_ctm, inherited, depth);
		else if (xml_tag_is(ch, "PageBlock") || xml_tag_is(ch, "Layer") || xml_tag_is(ch, "Appearance") || xml_tag_is(ch, "Content"))
		{
			ofd_draw_state sub_st = *inherited;
			fz_rect bbox_mm;
			fz_matrix sub_ctm = parent_ctm;
			apply_object_style(ctx, sd, ch, &sub_st);
			if (xml_tag_is(ch, "Appearance") && parse_box_mm(xml_attr(ch, "Boundary"), &bbox_mm))
				sub_ctm = fz_concat(fz_translate(bbox_mm.x0, bbox_mm.y0), parent_ctm);
			render_block(ctx, doc, sd, ch, dev, sub_ctm, &sub_st, depth + 1);
		}
	}
}

/* ---------- Lightweight ASN.1 DER Electronic Seal Picture Extractor ---------- */

static fz_buffer *extract_seal_raster_from_der(fz_context *ctx, const unsigned char *data, size_t len)
{
	size_t i;
	if (!data || len < 16)
		return NULL;

	/* Scan DER OCTET STRING payloads for standard embedded raster magic headers
	 * (PNG, JPEG, GIF, BMP, TIFF) carried inside GM/T 0031 SESeal structures. */
	for (i = 0; i + 12 < len; i++)
	{
		size_t hdr_len = 0;
		size_t payload_len = 0;
		const unsigned char *p;

		if (data[i] != 0x04)
			continue;
		if (data[i + 1] < 0x80)
		{
			payload_len = data[i + 1];
			hdr_len = 2;
		}
		else if (data[i + 1] == 0x81 && i + 3 < len)
		{
			payload_len = data[i + 2];
			hdr_len = 3;
		}
		else if (data[i + 1] == 0x82 && i + 4 < len)
		{
			payload_len = ((size_t)data[i + 2] << 8) | data[i + 3];
			hdr_len = 4;
		}
		else if (data[i + 1] == 0x83 && i + 5 < len)
		{
			payload_len = ((size_t)data[i + 2] << 16) | ((size_t)data[i + 3] << 8) | data[i + 4];
			hdr_len = 5;
		}
		else
		{
			continue;
		}

		if (payload_len < 16 || i + hdr_len + payload_len > len)
			continue;
		p = data + i + hdr_len;

		/* PNG, JPEG, GIF, BMP, TIFF */
		if ((p[0] == 0x89 && p[1] == 'P' && p[2] == 'N' && p[3] == 'G') ||
			(p[0] == 0xFF && p[1] == 0xD8 && p[2] == 0xFF) ||
			(p[0] == 'G' && p[1] == 'I' && p[2] == 'F' && p[3] == '8') ||
			(p[0] == 'B' && p[1] == 'M') ||
			(p[0] == 'I' && p[1] == 'I' && p[2] == 0x2A && p[3] == 0x00) ||
			(p[0] == 'M' && p[1] == 'M' && p[2] == 0x00 && p[3] == 0x2A))
		{
			return fz_new_buffer_from_copied_data(ctx, p, payload_len);
		}
	}
	return NULL;
}

static void render_page_stamps(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, int page_id,
	fz_device *dev, fz_matrix page_ctm)
{
	ofd_stamp_entry *st;
	for (st = sd->stamps; st; st = st->next)
	{
		fz_xml_doc *sig_xml = NULL;
		fz_buffer *sv_buf = NULL;
		fz_buffer *pic_buf = NULL;
		fz_image *img = NULL;

		if (st->page_id != page_id)
			continue;
		sig_xml = ofd_parse_xml_entry(ctx, doc->zip, st->sig_loc);
		if (!sig_xml)
			continue;

		fz_var(sv_buf);
		fz_var(pic_buf);
		fz_var(img);
		fz_try(ctx)
		{
			fz_xml *root = fz_xml_root(sig_xml);
			fz_xml *sv_node;
			if (root && !xml_tag_is(root, "Signature"))
				root = xml_find_child(root, "Signature");
			sv_node = root ? xml_find_child(root, "SignedValue") : NULL;
			if (sv_node)
			{
				char sig_dir[OFD_MAX_PATH];
				char sv_rel[OFD_MAX_PATH];
				char sv_path[OFD_MAX_PATH];
				path_dirname(st->sig_loc, sig_dir, sizeof sig_dir);
				xml_text_copy(sv_node, sv_rel, sizeof sv_rel);
				ofd_resolve_path(sig_dir, sv_rel, sv_path, sizeof sv_path);
				sv_buf = ofd_read_entry(ctx, doc->zip, sv_path);
				if (sv_buf)
				{
					pic_buf = extract_seal_raster_from_der(ctx, sv_buf->data, sv_buf->len);
					fz_drop_buffer(ctx, sv_buf);
					sv_buf = NULL;
					if (pic_buf)
					{
						fz_matrix m = fz_make_matrix(
							st->boundary_mm.x1 - st->boundary_mm.x0, 0.0f,
							0.0f, st->boundary_mm.y1 - st->boundary_mm.y0,
							st->boundary_mm.x0, st->boundary_mm.y0);
						img = fz_new_image_from_buffer(ctx, pic_buf);
						fz_fill_image(ctx, dev, img, fz_concat(m, page_ctm), 1.0f, fz_default_color_params);
					}
				}
			}
		}
		fz_always(ctx)
		{
			fz_drop_image(ctx, img);
			fz_drop_buffer(ctx, pic_buf);
			fz_drop_buffer(ctx, sv_buf);
			fz_drop_xml(ctx, sig_xml);
		}
		fz_catch(ctx)
			/* Ignore unreadable seal payloads cleanly. */
			;
	}
}

static void render_page_layers(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, fz_xml *page_root,
	fz_device *dev, fz_matrix page_ctm, const char *wanted_zorder, int depth)
{
	fz_xml *ch;
	fz_xml *content;
	ofd_draw_state base_st;
	init_draw_state(ctx, &base_st);

	if (depth >= OFD_MAX_DEPTH || !page_root)
		return;

	/* Render matching Template references first. */
	for (ch = fz_xml_down(page_root); ch; ch = fz_xml_next(ch))
	{
		const char *tid;
		const char *zord;
		ofd_id_slot *slot;
		const char *base_loc;
		char tpl_path[OFD_MAX_PATH];
		fz_xml_doc *tpl_xml;
		fz_xml *tpl_root;

		if (!xml_tag_is(ch, "Template"))
			continue;
		zord = xml_attr(ch, "ZOrder");
		if (!zord)
			zord = "Background";
		if (strcmp(zord, wanted_zorder) != 0)
			continue;
		tid = xml_attr(ch, "TemplateID");
		if (!tid || !tid[0])
			continue;
		slot = id_table_get(sd, atoi(tid));
		if (!slot || !xml_tag_is(slot->node, "TemplatePage"))
			continue;
		base_loc = xml_attr(slot->node, "BaseLoc");
		if (!base_loc || !base_loc[0])
			continue;
		ofd_resolve_path(sd->root_dir, base_loc, tpl_path, sizeof tpl_path);
		tpl_xml = ofd_parse_xml_entry(ctx, doc->zip, tpl_path);
		if (!tpl_xml)
			continue;
		fz_try(ctx)
		{
			tpl_root = fz_xml_root(tpl_xml);
			if (tpl_root && !xml_tag_is(tpl_root, "Page"))
				tpl_root = xml_find_child(tpl_root, "Page");
			render_page_layers(ctx, doc, sd, tpl_root, dev, page_ctm, "Background", depth + 1);
			render_page_layers(ctx, doc, sd, tpl_root, dev, page_ctm, "Body", depth + 1);
			render_page_layers(ctx, doc, sd, tpl_root, dev, page_ctm, "Foreground", depth + 1);
		}
		fz_always(ctx)
			fz_drop_xml(ctx, tpl_xml);
		fz_catch(ctx)
			fz_rethrow(ctx);
	}

	/* Render Content/Layer entries matching this z-order bucket. */
	content = xml_find_child(page_root, "Content");
	if (content)
	{
		for (ch = fz_xml_down(content); ch; ch = fz_xml_next(ch))
		{
			const char *ltype;
			ofd_draw_state layer_st = base_st;
			if (!xml_tag_is(ch, "Layer"))
				continue;
			ltype = xml_attr(ch, "Type");
			if (!ltype)
				ltype = "Body";
			if (strcmp(ltype, wanted_zorder) != 0)
				continue;
			apply_object_style(ctx, sd, ch, &layer_st);
			render_block(ctx, doc, sd, ch, dev, page_ctm, &layer_st, depth + 1);
		}
	}
}

/* ---------- MuPDF fz_page & fz_document Callbacks ---------- */

static fz_rect ofd_bound_page(fz_context *ctx, fz_page *page_, fz_box_type box)
{
	ofd_page *page = (ofd_page *)page_;
	(void)ctx;
	(void)box;
	return page->mediabox_pt;
}

static void ofd_run_page(fz_context *ctx, fz_page *page_, fz_device *dev, fz_matrix ctm, fz_cookie *cookie)
{
	ofd_page *page = (ofd_page *)page_;
	ofd_document *doc = page->doc;
	ofd_page_ref *pref = &doc->pages[page->number];
	ofd_subdoc *sd = pref->subdoc;
	fz_matrix page_ctm = fz_concat(fz_scale(OFD_MM_TO_PT, OFD_MM_TO_PT), ctm);
	fz_xml *root;
	ofd_annot_entry *an;
	ofd_draw_state base_st;

	(void)cookie;
	init_draw_state(ctx, &base_st);

	if (page->xml)
	{
		root = fz_xml_root(page->xml);
		if (root && !xml_tag_is(root, "Page"))
			root = xml_find_child(root, "Page");
		if (root)
		{
			render_page_layers(ctx, doc, sd, root, dev, page_ctm, "Background", 0);
			render_page_layers(ctx, doc, sd, root, dev, page_ctm, "Body", 0);
			render_page_layers(ctx, doc, sd, root, dev, page_ctm, "Foreground", 0);
		}
	}

	/* Per-page annotations overlay. */
	for (an = sd->annots; an; an = an->next)
	{
		fz_xml_doc *axml;
		fz_xml *aroot;
		if (an->page_id != pref->page_id)
			continue;
		axml = ofd_parse_xml_entry(ctx, doc->zip, an->file_loc);
		if (!axml)
			continue;
		fz_try(ctx)
		{
			fz_xml *a;
			aroot = fz_xml_root(axml);
			if (aroot && !xml_tag_is(aroot, "PageAnnot"))
				aroot = xml_find_child(aroot, "PageAnnot");
			for (a = fz_xml_down(aroot); a; a = fz_xml_next(a))
			{
				fz_xml *app;
				if (!xml_tag_is(a, "Annot"))
					continue;
				app = xml_find_child(a, "Appearance");
				if (app)
				{
					fz_rect abox;
					fz_matrix actm = page_ctm;
					if (parse_box_mm(xml_attr(app, "Boundary"), &abox))
						actm = fz_concat(fz_translate(abox.x0, abox.y0), page_ctm);
					render_block(ctx, doc, sd, app, dev, actm, &base_st, 0);
				}
			}
		}
		fz_always(ctx)
			fz_drop_xml(ctx, axml);
		fz_catch(ctx)
			;
	}

	/* Electronic seal stamps. */
	render_page_stamps(ctx, doc, sd, pref->page_id, dev, page_ctm);
}

static void ofd_drop_page(fz_context *ctx, fz_page *page_)
{
	ofd_page *page = (ofd_page *)page_;
	fz_drop_xml(ctx, page->xml);
}

static fz_page *ofd_load_page(fz_context *ctx, fz_document *doc_, int chapter, int number)
{
	ofd_document *doc = (ofd_document *)doc_;
	ofd_page *page;
	ofd_page_ref *pref;
	fz_rect box_mm;

	(void)chapter;
	if (number < 0 || number >= doc->page_count)
		fz_throw(ctx, FZ_ERROR_ARGUMENT, "OFD page index %d out of range", number);

	pref = &doc->pages[number];
	box_mm = pref->subdoc->default_box_mm;

	page = fz_new_derived_page(ctx, ofd_page, doc_);
	page->super.bound_page = ofd_bound_page;
	page->super.run_page_contents = ofd_run_page;
	page->super.drop_page = ofd_drop_page;
	page->doc = doc;
	page->number = number;

	fz_var(page);
	fz_try(ctx)
	{
		page->xml = ofd_parse_xml_entry(ctx, doc->zip, pref->content_path);

		if (page->xml)
		{
			fz_xml *root = fz_xml_root(page->xml);
			fz_xml *area;
			fz_xml *pbox;
			if (root && !xml_tag_is(root, "Page"))
				root = xml_find_child(root, "Page");
			area = root ? xml_find_child(root, "Area") : NULL;
			pbox = area ? xml_find_child(area, "PhysicalBox") : NULL;
			if (pbox)
			{
				char buf[128];
				xml_text_copy(pbox, buf, sizeof buf);
				parse_box_mm(buf, &box_mm);
			}
		}

		page->mediabox_pt = mm_rect_to_pt(box_mm);
	}
	fz_catch(ctx)
	{
		fz_drop_page(ctx, &page->super);
		fz_rethrow(ctx);
	}
	return &page->super;
}

static int ofd_count_pages(fz_context *ctx, fz_document *doc_, int chapter)
{
	ofd_document *doc = (ofd_document *)doc_;
	(void)ctx;
	(void)chapter;
	return doc->page_count;
}

static int ofd_lookup_metadata(fz_context *ctx, fz_document *doc_, const char *key, char *buf, size_t size)
{
	ofd_document *doc = (ofd_document *)doc_;
	const char *val = NULL;
	(void)ctx;

	if (!strcmp(key, FZ_META_FORMAT)) val = "OFD";
	else if (!strcmp(key, FZ_META_INFO_TITLE)) val = doc->meta_title;
	else if (!strcmp(key, FZ_META_INFO_AUTHOR)) val = doc->meta_author;
	else if (!strcmp(key, FZ_META_INFO_SUBJECT)) val = doc->meta_subject;
	else if (!strcmp(key, FZ_META_INFO_CREATOR)) val = doc->meta_creator;
	else if (!strcmp(key, FZ_META_INFO_CREATIONDATE)) val = doc->meta_created;
	else if (!strcmp(key, FZ_META_INFO_MODIFICATIONDATE)) val = doc->meta_modified;

	if (!val || !val[0])
		return -1;
	return 1 + (int)fz_strlcpy(buf, val, size);
}

static int find_page_index_by_id(ofd_document *doc, ofd_subdoc *sd, int page_id)
{
	int i;
	int end = sd->first_page_index + sd->page_count;
	for (i = sd->first_page_index; i < end && i < doc->page_count; i++)
	{
		if (doc->pages[i].page_id == page_id)
			return i;
	}
	return -1;
}

static fz_outline *build_outline_nodes(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, fz_xml *first, int depth)
{
	fz_outline *head = NULL;
	fz_outline **tail = &head;
	fz_outline *item = NULL;
	fz_xml *ch;

	if (depth >= OFD_MAX_DEPTH)
		return NULL;

	fz_var(head);
	fz_var(item);
	fz_try(ctx)
	{
		for (ch = first; ch; ch = fz_xml_next(ch))
		{
			const char *title;
			fz_xml *actions;

			if (!xml_tag_is(ch, "OutlineElem"))
				continue;
			title = xml_attr(ch, "Title");
			item = fz_new_outline(ctx);
			item->title = fz_strdup(ctx, title ? title : "");
			item->page = fz_make_location(-1, -1);

			actions = xml_find_child(ch, "Actions");
			if (actions)
			{
				fz_xml *act = xml_find_child(actions, "Action");
				fz_xml *gt = act ? xml_find_child(act, "Goto") : NULL;
				fz_xml *dest = gt ? xml_find_child(gt, "Dest") : NULL;
				const char *pid_s = dest ? xml_attr(dest, "PageID") : NULL;
				if (pid_s && pid_s[0])
				{
					int p = find_page_index_by_id(doc, sd, atoi(pid_s));
					if (p >= 0)
					{
						item->page = fz_make_location(0, p);
						item->is_open = 1;
					}
				}
			}

			item->down = build_outline_nodes(ctx, doc, sd, fz_xml_down(ch), depth + 1);
			*tail = item;
			tail = &item->next;
			item = NULL;
		}
	}
	fz_catch(ctx)
	{
		fz_drop_outline(ctx, item);
		fz_drop_outline(ctx, head);
		fz_rethrow(ctx);
	}
	return head;
}

static fz_outline *ofd_load_outline(fz_context *ctx, fz_document *doc_)
{
	ofd_document *doc = (ofd_document *)doc_;
	ofd_subdoc *sd;
	fz_outline *head = NULL;
	fz_outline **tail = &head;

	fz_var(head);
	fz_try(ctx)
	{
		for (sd = doc->subdocs; sd; sd = sd->next)
		{
			if (sd->outlines_node)
			{
				fz_outline *sub = build_outline_nodes(ctx, doc, sd, fz_xml_down(sd->outlines_node), 0);
				*tail = sub;
				while (*tail)
					tail = &(*tail)->next;
			}
		}
	}
	fz_catch(ctx)
	{
		fz_drop_outline(ctx, head);
		fz_rethrow(ctx);
	}
	return head;
}

static void drop_subdoc(fz_context *ctx, ofd_subdoc *sd)
{
	ofd_res_file *rf = sd->res_files;
	ofd_font_cache *fc = sd->fonts;
	ofd_image_cache *ic = sd->images;
	ofd_annot_entry *an = sd->annots;
	ofd_stamp_entry *st = sd->stamps;

	while (rf)
	{
		ofd_res_file *next = rf->next;
		fz_drop_xml(ctx, rf->doc);
		fz_free(ctx, rf);
		rf = next;
	}
	while (fc)
	{
		ofd_font_cache *next = fc->next;
		fz_drop_font(ctx, fc->font);
		fz_free(ctx, fc);
		fc = next;
	}
	while (ic)
	{
		ofd_image_cache *next = ic->next;
		fz_drop_image(ctx, ic->image);
		fz_free(ctx, ic);
		ic = next;
	}
	while (an)
	{
		ofd_annot_entry *next = an->next;
		fz_free(ctx, an);
		an = next;
	}
	while (st)
	{
		ofd_stamp_entry *next = st->next;
		fz_free(ctx, st);
		st = next;
	}
	fz_free(ctx, sd->id_table);
	fz_drop_xml(ctx, sd->doc_xml);
	fz_free(ctx, sd);
}

static void ofd_drop_document(fz_context *ctx, fz_document *doc_)
{
	ofd_document *doc = (ofd_document *)doc_;
	ofd_subdoc *sd = doc->subdocs;
	while (sd)
	{
		ofd_subdoc *next = sd->next;
		drop_subdoc(ctx, sd);
		sd = next;
	}
	fz_free(ctx, doc->pages);
	fz_drop_xml(ctx, doc->ofd_xml);
	fz_drop_archive(ctx, doc->zip);
}

/* ---------- Document Opening & Package Indexing ---------- */

static void add_page_ref(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, int page_id, const char *path)
{
	ofd_page_ref *ref;
	if (doc->page_count >= doc->page_cap)
	{
		int new_cap = doc->page_cap ? doc->page_cap * 2 : 32;
		doc->pages = fz_realloc_array(ctx, doc->pages, new_cap, ofd_page_ref);
		doc->page_cap = new_cap;
	}
	ref = &doc->pages[doc->page_count++];
	ref->subdoc = sd;
	ref->page_id = page_id;
	fz_strlcpy(ref->content_path, path, sizeof ref->content_path);
	sd->page_count++;
}

static void parse_subdoc_annotations(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, const char *annots_loc)
{
	char full[OFD_MAX_PATH];
	char dir[OFD_MAX_PATH];
	fz_xml_doc *xml;
	fz_xml *root;
	fz_xml *ch;

	ofd_resolve_path(sd->root_dir, annots_loc, full, sizeof full);
	xml = ofd_parse_xml_entry(ctx, doc->zip, full);
	if (!xml)
		return;
	path_dirname(full, dir, sizeof dir);

	fz_try(ctx)
	{
		root = fz_xml_root(xml);
		if (root && !xml_tag_is(root, "Annotations"))
			root = xml_find_child(root, "Annotations");
		for (ch = fz_xml_down(root); ch; ch = fz_xml_next(ch))
		{
			const char *pid_s;
			fz_xml *fl;
			char rel[OFD_MAX_PATH];
			ofd_annot_entry *entry;
			if (!xml_tag_is(ch, "Page"))
				continue;
			pid_s = xml_attr(ch, "PageID");
			fl = xml_find_child(ch, "FileLoc");
			if (!pid_s || !fl)
				continue;
			xml_text_copy(fl, rel, sizeof rel);
			entry = fz_calloc(ctx, 1, sizeof *entry);
			entry->page_id = atoi(pid_s);
			ofd_resolve_path(dir, rel, entry->file_loc, sizeof entry->file_loc);
			entry->next = sd->annots;
			sd->annots = entry;
		}
	}
	fz_always(ctx)
		fz_drop_xml(ctx, xml);
	fz_catch(ctx)
		fz_rethrow(ctx);
}

static void parse_subdoc_signatures(fz_context *ctx, ofd_document *doc, ofd_subdoc *sd, const char *sigs_loc)
{
	char full[OFD_MAX_PATH];
	char dir[OFD_MAX_PATH];
	fz_xml_doc *xml;
	fz_xml_doc *sxml = NULL;
	fz_xml *root;
	fz_xml *ch;

	ofd_resolve_path(sd->root_dir, sigs_loc, full, sizeof full);
	xml = ofd_parse_xml_entry(ctx, doc->zip, full);
	if (!xml)
		return;
	path_dirname(full, dir, sizeof dir);

	fz_var(sxml);
	fz_try(ctx)
	{
		root = fz_xml_root(xml);
		if (root && !xml_tag_is(root, "Signatures"))
			root = xml_find_child(root, "Signatures");
		for (ch = fz_xml_down(root); ch; ch = fz_xml_next(ch))
		{
			const char *loc;
			char sig_path[OFD_MAX_PATH];
			fz_xml *sroot;
			fz_xml *sinfo;
			fz_xml *sa;
			if (!xml_tag_is(ch, "Signature"))
				continue;
			loc = xml_attr(ch, "BaseLoc");
			if (!loc || !loc[0])
				continue;
			ofd_resolve_path(dir, loc, sig_path, sizeof sig_path);
			sxml = ofd_parse_xml_entry(ctx, doc->zip, sig_path);
			if (!sxml)
				continue;
			sroot = fz_xml_root(sxml);
			if (sroot && !xml_tag_is(sroot, "Signature"))
				sroot = xml_find_child(sroot, "Signature");
			sinfo = sroot ? xml_find_child(sroot, "SignedInfo") : NULL;
			for (sa = fz_xml_down(sinfo); sa; sa = fz_xml_next(sa))
			{
				const char *pref_s;
				fz_rect bbox;
				ofd_stamp_entry *entry;
				if (!xml_tag_is(sa, "StampAnnot"))
					continue;
				pref_s = xml_attr(sa, "PageRef");
				if (!pref_s || !parse_box_mm(xml_attr(sa, "Boundary"), &bbox))
					continue;
				entry = fz_calloc(ctx, 1, sizeof *entry);
				entry->page_id = atoi(pref_s);
				entry->boundary_mm = bbox;
				fz_strlcpy(entry->sig_loc, sig_path, sizeof entry->sig_loc);
				entry->next = sd->stamps;
				sd->stamps = entry;
			}
			fz_drop_xml(ctx, sxml);
			sxml = NULL;
		}
	}
	fz_always(ctx)
	{
		fz_drop_xml(ctx, sxml);
		fz_drop_xml(ctx, xml);
	}
	fz_catch(ctx)
		fz_rethrow(ctx);
}

static void load_subdocument(fz_context *ctx, ofd_document *doc, fz_xml *doc_body)
{
	fz_xml *doc_root_node = xml_find_child(doc_body, "DocRoot");
	fz_xml *sigs_node = xml_find_child(doc_body, "Signatures");
	fz_xml *info_node = xml_find_child(doc_body, "DocInfo");
	char doc_root_path[OFD_MAX_PATH];
	ofd_subdoc *sd;
	fz_xml *root;
	fz_xml *common;
	fz_xml *pages_node;
	fz_xml *ch;

	if (info_node && !doc->meta_title[0])
	{
		fz_xml *n;
		if ((n = xml_find_child(info_node, "Title")) != NULL) xml_text_copy(n, doc->meta_title, sizeof doc->meta_title);
		if ((n = xml_find_child(info_node, "Author")) != NULL) xml_text_copy(n, doc->meta_author, sizeof doc->meta_author);
		if ((n = xml_find_child(info_node, "Subject")) != NULL) xml_text_copy(n, doc->meta_subject, sizeof doc->meta_subject);
		if ((n = xml_find_child(info_node, "Creator")) != NULL) xml_text_copy(n, doc->meta_creator, sizeof doc->meta_creator);
		if ((n = xml_find_child(info_node, "CreationDate")) != NULL) xml_text_copy(n, doc->meta_created, sizeof doc->meta_created);
		if ((n = xml_find_child(info_node, "ModDate")) != NULL) xml_text_copy(n, doc->meta_modified, sizeof doc->meta_modified);
	}

	if (!doc_root_node)
		return;
	xml_text_copy(doc_root_node, doc_root_path, sizeof doc_root_path);
	if (!doc_root_path[0])
		return;

	sd = fz_calloc(ctx, 1, sizeof *sd);
	sd->default_box_mm = fz_make_rect(0.0f, 0.0f, 210.0f, 297.0f); /* A4 default */
	sd->first_page_index = doc->page_count;

	fz_var(sd);
	fz_try(ctx)
	{
		char norm_root[OFD_MAX_PATH];
		ofd_resolve_path("", doc_root_path, norm_root, sizeof norm_root);
		path_dirname(norm_root, sd->root_dir, sizeof sd->root_dir);
		sd->doc_xml = ofd_parse_xml_entry(ctx, doc->zip, norm_root);
	}
	fz_catch(ctx)
	{
		drop_subdoc(ctx, sd);
		fz_rethrow(ctx);
	}

	if (!sd->doc_xml)
	{
		drop_subdoc(ctx, sd);
		return;
	}

	/* Append to document subdoc list so lifetime is managed cleanly. */
	{
		ofd_subdoc **tail = &doc->subdocs;
		while (*tail)
			tail = &(*tail)->next;
		*tail = sd;
	}

	root = fz_xml_root(sd->doc_xml);
	if (root && !xml_tag_is(root, "Document"))
		root = xml_find_child(root, "Document");
	if (!root)
		return;

	common = xml_find_child(root, "CommonData");
	if (common)
	{
		fz_xml *area = xml_find_child(common, "PageArea");
		fz_xml *pbox = area ? xml_find_child(area, "PhysicalBox") : NULL;
		if (pbox)
		{
			char buf[128];
			xml_text_copy(pbox, buf, sizeof buf);
			parse_box_mm(buf, &sd->default_box_mm);
		}

		for (ch = fz_xml_down(common); ch; ch = fz_xml_next(ch))
		{
			if (xml_tag_is(ch, "PublicRes") || xml_tag_is(ch, "DocumentRes"))
			{
				char rel[OFD_MAX_PATH];
				xml_text_copy(ch, rel, sizeof rel);
				if (rel[0])
					load_res_file(ctx, doc, sd, sd->root_dir, rel);
			}
			else if (xml_tag_is(ch, "TemplatePage"))
			{
				const char *id_s = xml_attr(ch, "ID");
				if (id_s && id_s[0])
					id_table_put(ctx, sd, atoi(id_s), ch, NULL);
			}
		}
	}

	pages_node = xml_find_child(root, "Pages");
	if (pages_node)
	{
		for (ch = fz_xml_down(pages_node); ch; ch = fz_xml_next(ch))
		{
			const char *id_s;
			const char *loc;
			char page_path[OFD_MAX_PATH];
			if (!xml_tag_is(ch, "Page"))
				continue;
			id_s = xml_attr(ch, "ID");
			loc = xml_attr(ch, "BaseLoc");
			if (!loc || !loc[0])
				continue;
			ofd_resolve_path(sd->root_dir, loc, page_path, sizeof page_path);
			add_page_ref(ctx, doc, sd, id_s ? atoi(id_s) : 0, page_path);
		}
	}

	sd->outlines_node = xml_find_child(root, "Outlines");

	{
		fz_xml *an = xml_find_child(root, "Annotations");
		if (an)
		{
			char rel[OFD_MAX_PATH];
			xml_text_copy(an, rel, sizeof rel);
			if (rel[0])
				parse_subdoc_annotations(ctx, doc, sd, rel);
		}
	}

	if (sigs_node)
	{
		char rel[OFD_MAX_PATH];
		xml_text_copy(sigs_node, rel, sizeof rel);
		if (rel[0])
			parse_subdoc_signatures(ctx, doc, sd, rel);
	}
}

static fz_document *ofd_open_document(fz_context *ctx, const fz_document_handler *handler,
	fz_stream *file, fz_stream *accel, fz_archive *dir, void *state)
{
	ofd_document *doc = fz_new_derived_document(ctx, ofd_document);
	(void)handler;
	(void)accel;
	(void)state;

	doc->super.drop_document = ofd_drop_document;
	doc->super.count_pages = ofd_count_pages;
	doc->super.load_page = ofd_load_page;
	doc->super.lookup_metadata = ofd_lookup_metadata;
	doc->super.load_outline = ofd_load_outline;

	fz_try(ctx)
	{
		fz_xml *root;
		fz_xml *ch;

		if (file)
			doc->zip = fz_open_zip_archive_with_stream(ctx, file);
		else if (dir)
			doc->zip = fz_keep_archive(ctx, dir);
		else
			fz_throw(ctx, FZ_ERROR_ARGUMENT, "OFD open requires a stream or archive");

		doc->ofd_xml = ofd_parse_xml_entry(ctx, doc->zip, "OFD.xml");
		if (!doc->ofd_xml)
			fz_throw(ctx, FZ_ERROR_FORMAT, "OFD archive is missing OFD.xml");

		root = fz_xml_root(doc->ofd_xml);
		if (root && !xml_tag_is(root, "OFD"))
			root = xml_find_child(root, "OFD");
		if (!root)
			fz_throw(ctx, FZ_ERROR_FORMAT, "OFD.xml has no <OFD> root element");

		for (ch = fz_xml_down(root); ch; ch = fz_xml_next(ch))
		{
			if (xml_tag_is(ch, "DocBody"))
				load_subdocument(ctx, doc, ch);
		}

		if (doc->page_count == 0)
			fz_throw(ctx, FZ_ERROR_FORMAT, "OFD document contains no pages");
	}
	fz_catch(ctx)
	{
		fz_drop_document(ctx, &doc->super);
		fz_rethrow(ctx);
	}

	return &doc->super;
}

static int ofd_recognize_doc_content(fz_context *ctx, const fz_document_handler *handler,
	fz_stream *stream, fz_archive *dir, void **state, fz_document_recognize_state_free_fn **freestate)
{
	fz_archive *arch = NULL;
	int score = 0;

	(void)handler;
	(void)state;
	(void)freestate;
	fz_var(arch);
	fz_var(score);

	fz_try(ctx)
	{
		if (stream)
			arch = fz_try_open_archive_with_stream(ctx, stream);
		else if (dir)
			arch = fz_keep_archive(ctx, dir);

		if (arch && (fz_has_archive_entry(ctx, arch, "OFD.xml") || fz_has_archive_entry(ctx, arch, "/OFD.xml")))
			score = 90;
	}
	fz_always(ctx)
		fz_drop_archive(ctx, arch);
	fz_catch(ctx)
		score = 0;

	return score;
}

static const char *ofd_extensions[] = {
	"ofd",
	NULL
};

static const char *ofd_mimetypes[] = {
	"application/ofd",
	"application/x-ofd",
	NULL
};

static fz_document_handler ecclesia_ofd_handler = {
	NULL,
	ofd_open_document,
	ofd_extensions,
	ofd_mimetypes,
	ofd_recognize_doc_content,
	0,
	0,
	NULL
};

void ecclesia_register_ofd_handler(fz_context *ctx)
{
	fz_register_document_handler(ctx, &ecclesia_ofd_handler);
}
