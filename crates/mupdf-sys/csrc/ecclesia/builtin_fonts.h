/* EcclesiaPDF built-in font loader bridge for MuPDF. */

#ifndef ECCLESIA_BUILTIN_FONTS_H
#define ECCLESIA_BUILTIN_FONTS_H

#ifdef __cplusplus
extern "C" {
#endif

/* Returns immutable font bytes valid for the process lifetime, or NULL if not bundled. */
typedef const unsigned char *(*ecclesia_builtin_font_loader)(const char *file_name, int *size);

void ecclesia_set_builtin_font_loader(ecclesia_builtin_font_loader loader);

#ifdef __cplusplus
}
#endif

#endif /* ECCLESIA_BUILTIN_FONTS_H */
