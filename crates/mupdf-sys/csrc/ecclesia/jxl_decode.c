/* EcclesiaPDF JPEG XL decoder bridge for MuPDF.
 *
 * Delegates JPEG XL parsing and pixel decoding to EcclesiaPDF's pure-Rust
 * jxl-oxide decoder registered via ex_set_jxl_decoder(). Zero C jxldec code,
 * zero C++ runtime overhead, full ICC profile and alpha handling.
 */

#include "mupdf/fitz.h"
#include "pixmap-imp.h"
#include "ecclesia/jxl_decode.h"

#include <stdint.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
static INIT_ONCE g_jxl_init_once = INIT_ONCE_STATIC_INIT;
static CRITICAL_SECTION g_jxl_cs;

static BOOL CALLBACK ec_jxl_init_cb(PINIT_ONCE once, PVOID param, PVOID *ctx_out)
{
	(void)once;
	(void)param;
	(void)ctx_out;
	InitializeCriticalSection(&g_jxl_cs);
	return TRUE;
}

static void ec_jxl_lock(void)
{
	InitOnceExecuteOnce(&g_jxl_init_once, ec_jxl_init_cb, NULL, NULL);
	EnterCriticalSection(&g_jxl_cs);
}

static void ec_jxl_unlock(void)
{
	LeaveCriticalSection(&g_jxl_cs);
}
#else
#include <pthread.h>
static pthread_mutex_t g_jxl_mutex = PTHREAD_MUTEX_INITIALIZER;

static void ec_jxl_lock(void)
{
	pthread_mutex_lock(&g_jxl_mutex);
}

static void ec_jxl_unlock(void)
{
	pthread_mutex_unlock(&g_jxl_mutex);
}
#endif

enum {
	EC_JXL_DPI = 72
};

static ex_jxl_decoder g_jxl_decoder = NULL;
static ex_jxl_free g_jxl_free = NULL;

void ecclesia_set_jxl_decoder(ex_jxl_decoder decoder, ex_jxl_free free_fn)
{
	ec_jxl_lock();
	g_jxl_decoder = decoder;
	g_jxl_free = free_fn;
	ec_jxl_unlock();
}

static fz_pixmap *decode_jxl_internal(fz_context *ctx, const unsigned char *data, size_t size,
	fz_colorspace *defcs, int decode_pixels, int *out_w, int *out_h, fz_colorspace **out_cs)
{
	ex_jxl_decoder decoder;
	ex_jxl_free free_fn;
	ex_jxl_result res;
	fz_pixmap *pix = NULL;

	ec_jxl_lock();
	decoder = g_jxl_decoder;
	free_fn = g_jxl_free;
	ec_jxl_unlock();

	if (!decoder)
		fz_throw(ctx, FZ_ERROR_UNSUPPORTED, "JPEG XL decoder is not registered");

	memset(&res, 0, sizeof res);
	if (!decoder(data, size, decode_pixels, &res) || res.width <= 0 || res.height <= 0
		|| (res.channels != 1 && res.channels != 3 && res.channels != 4))
	{
		if (free_fn)
			free_fn(&res);
		fz_throw(ctx, FZ_ERROR_FORMAT, "invalid JPEG XL image");
	}

	fz_var(pix);

	fz_try(ctx)
	{
		int is_gray = (res.channels == 1);
		int is_cmyk = (res.channels == 4);
		int has_alpha = (res.has_alpha != 0);

		*out_w = res.width;
		*out_h = res.height;

		if (defcs && fz_colorspace_n(ctx, defcs) == res.channels)
		{
			*out_cs = fz_keep_colorspace(ctx, defcs);
		}
		else if (res.icc && res.icc_len > 0)
		{
			fz_buffer *icc = fz_new_buffer_from_copied_data(ctx, res.icc, res.icc_len);
			int cs_type = is_gray ? FZ_COLORSPACE_GRAY : (is_cmyk ? FZ_COLORSPACE_CMYK : FZ_COLORSPACE_RGB);
			fz_try(ctx)
				*out_cs = fz_new_icc_colorspace(ctx, cs_type, 0, "JPEG XL", icc);
			fz_always(ctx)
				fz_drop_buffer(ctx, icc);
			fz_catch(ctx)
				*out_cs = fz_keep_colorspace(ctx, is_gray ? fz_device_gray(ctx) : (is_cmyk ? fz_device_cmyk(ctx) : fz_device_rgb(ctx)));
		}
		else
		{
			*out_cs = fz_keep_colorspace(ctx, is_gray ? fz_device_gray(ctx) : (is_cmyk ? fz_device_cmyk(ctx) : fz_device_rgb(ctx)));
		}

		if (decode_pixels)
		{
			size_t bpp = (size_t)(res.channels + (has_alpha ? 1 : 0));
			size_t row_bytes;
			size_t expected;
			int y;

			if ((size_t)res.width > SIZE_MAX / bpp)
				fz_throw(ctx, FZ_ERROR_LIMIT, "JPEG XL row size overflow");
			row_bytes = (size_t)res.width * bpp;
			if ((size_t)res.height > SIZE_MAX / row_bytes)
				fz_throw(ctx, FZ_ERROR_LIMIT, "JPEG XL pixel buffer overflow");
			expected = row_bytes * (size_t)res.height;

			if (!res.pixels || res.pixels_len < expected)
				fz_throw(ctx, FZ_ERROR_FORMAT, "truncated JPEG XL pixel buffer");

			pix = fz_new_pixmap(ctx, *out_cs, *out_w, *out_h, NULL, has_alpha);
			if (pix->stride < 0 || row_bytes > (size_t)pix->stride)
				fz_throw(ctx, FZ_ERROR_FORMAT, "JPEG XL stride mismatch");
			fz_set_pixmap_resolution(ctx, pix, EC_JXL_DPI, EC_JXL_DPI);
			for (y = 0; y < *out_h; y++)
				memcpy(pix->samples + (size_t)y * (size_t)pix->stride, res.pixels + (size_t)y * row_bytes, row_bytes);

			if (has_alpha && !res.premultiplied)
				fz_premultiply_pixmap(ctx, pix);
		}
	}
	fz_always(ctx)
	{
		if (free_fn)
			free_fn(&res);
	}
	fz_catch(ctx)
	{
		fz_drop_pixmap(ctx, pix);
		fz_rethrow(ctx);
	}

	return pix;
}

fz_pixmap *fz_load_jxl(fz_context *ctx, const unsigned char *data, size_t size, fz_colorspace *defcs)
{
	fz_colorspace *cs = NULL;
	fz_pixmap *pix = NULL;
	int w = 0;
	int h = 0;

	fz_var(cs);
	fz_var(pix);

	fz_try(ctx)
		pix = decode_jxl_internal(ctx, data, size, defcs, 1, &w, &h, &cs);
	fz_always(ctx)
		fz_drop_colorspace(ctx, cs);
	fz_catch(ctx)
		fz_rethrow(ctx);

	return pix;
}

void fz_load_jxl_info(fz_context *ctx, const unsigned char *data, size_t size, int *w, int *h, int *xres, int *yres,
	fz_colorspace **cs)
{
	*cs = NULL;
	fz_try(ctx)
		decode_jxl_internal(ctx, data, size, NULL, 0, w, h, cs);
	fz_catch(ctx)
	{
		fz_drop_colorspace(ctx, *cs);
		*cs = NULL;
		fz_rethrow(ctx);
	}
	*xres = EC_JXL_DPI;
	*yres = EC_JXL_DPI;
}

fz_image *fz_new_jxl_image(fz_context *ctx, fz_buffer *buffer, fz_colorspace *defcs)
{
	fz_colorspace *cs = NULL;
	fz_compressed_buffer *compressed = NULL;
	fz_image *image = NULL;
	int w = 0;
	int h = 0;

	fz_var(cs);
	fz_var(compressed);
	fz_var(image);

	fz_try(ctx)
	{
		fz_compressed_buffer *owned;
		decode_jxl_internal(ctx, buffer->data, buffer->len, defcs, 0, &w, &h, &cs);
		compressed = fz_new_compressed_buffer(ctx);
		compressed->buffer = fz_keep_buffer(ctx, buffer);
		compressed->params.type = FZ_IMAGE_JXL;
		owned = compressed;
		compressed = NULL;
		image = fz_new_image_from_compressed_buffer(ctx, w, h, 8, cs, EC_JXL_DPI, EC_JXL_DPI, 0, 0, NULL, NULL, owned, NULL);
	}
	fz_always(ctx)
	{
		fz_drop_colorspace(ctx, cs);
		fz_drop_compressed_buffer(ctx, compressed);
	}
	fz_catch(ctx)
		fz_rethrow(ctx);

	return image;
}
