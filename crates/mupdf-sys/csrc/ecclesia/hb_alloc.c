/* EcclesiaPDF HarfBuzz allocator hooks.
 *
 * HarfBuzz frees internal singletons during process teardown (atexit), when no
 * MuPDF fz_context is active on the calling thread. Routing HarfBuzz directly
 * to the standard C allocator avoids NULL-context crashes at exit while
 * keeping allocation overhead minimal.
 */

#include <stdlib.h>

void *ecclesia_hb_malloc(size_t size)
{
	return malloc(size);
}

void *ecclesia_hb_calloc(size_t count, size_t size)
{
	return calloc(count, size);
}

void *ecclesia_hb_realloc(void *ptr, size_t size)
{
	return realloc(ptr, size);
}

void ecclesia_hb_free(void *ptr)
{
	free(ptr);
}
