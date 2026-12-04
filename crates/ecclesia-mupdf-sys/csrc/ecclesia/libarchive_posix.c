/* Minimal POSIX stubs for libarchive entry points not used by archive reading. */

#include <sys/types.h>
#include <archive.h>

int __archive_create_child(const char *cmd, int *child_stdin, int *child_stdout, pid_t *out_child);
void __archive_check_child(int in_fd, int out_fd);

int __archive_create_child(const char *cmd, int *child_stdin, int *child_stdout, pid_t *out_child)
{
	(void)cmd;
	(void)child_stdin;
	(void)child_stdout;
	(void)out_child;
	return ARCHIVE_FAILED;
}

void __archive_check_child(int in_fd, int out_fd)
{
	(void)in_fd;
	(void)out_fd;
}

int archive_read_disk_set_gname_lookup(struct archive *a, void *data, const char *(*lookup)(void *, la_int64_t),
	void (*cleanup)(void *))
{
	(void)a;
	(void)lookup;
	if (cleanup && data)
		cleanup(data);
	return ARCHIVE_FATAL;
}

int archive_read_disk_set_uname_lookup(struct archive *a, void *data, const char *(*lookup)(void *, la_int64_t),
	void (*cleanup)(void *))
{
	(void)a;
	(void)lookup;
	if (cleanup && data)
		cleanup(data);
	return ARCHIVE_FATAL;
}
