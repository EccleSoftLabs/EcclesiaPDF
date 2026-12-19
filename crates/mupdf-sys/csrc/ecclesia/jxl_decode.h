/* EcclesiaPDF JPEG XL decoder bridge for MuPDF (backed by pure-Rust jxl-oxide). */

#ifndef ECCLESIA_JXL_DECODE_H
#define ECCLESIA_JXL_DECODE_H

#include "mupdf/fitz.h"
#include "shim.h"

#ifdef __cplusplus
extern "C" {
#endif

void ecclesia_set_jxl_decoder(ex_jxl_decoder decoder, ex_jxl_free free_fn);

fz_pixmap *fz_load_jxl(fz_context *ctx, const unsigned char *data, size_t size, fz_colorspace *defcs);
void fz_load_jxl_info(fz_context *ctx, const unsigned char *data, size_t size, int *w, int *h, int *xres, int *yres,
	fz_colorspace **cs);
fz_image *fz_new_jxl_image(fz_context *ctx, fz_buffer *buffer, fz_colorspace *defcs);

#ifdef __cplusplus
}
#endif

#endif /* ECCLESIA_JXL_DECODE_H */
