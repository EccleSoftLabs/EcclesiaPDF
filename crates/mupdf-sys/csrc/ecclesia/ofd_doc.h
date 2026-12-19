/* EcclesiaPDF GB/T 33190-2016 OFD document handler for MuPDF. */

#ifndef ECCLESIA_OFD_DOC_H
#define ECCLESIA_OFD_DOC_H

#include "mupdf/fitz.h"

#ifdef __cplusplus
extern "C" {
#endif

void ecclesia_register_ofd_handler(fz_context *ctx);

#ifdef __cplusplus
}
#endif

#endif /* ECCLESIA_OFD_DOC_H */
