/* test-plugins: a LADSPA plugin for scripts/test-capture.py.
 *
 * test_probe copies In to Out, then sleeps "Delay (ms)" on every run. It
 * records, in slot "Slot" of the file TEST_PLUGINS_FILE names (mapped
 * shared, read by the test), the name of the thread that ran it last and
 * the samples it ran on. The test takes differences between two readings.
 *
 * Build: cc -O2 -shared -fPIC -o test-plugins.so test-plugins.c
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <ladspa.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <time.h>
#include <unistd.h>

#define SLOTS 8

struct slot {
	char thread[16];
	uint64_t samples;
}; /* 24 bytes; the test reads it as '<16sQ' */

static struct slot *slots;

static void map_slots(void)
{
	const char *path = getenv("TEST_PLUGINS_FILE");
	if (slots || !path)
		return;
	int fd = open(path, O_RDWR | O_CREAT | O_CLOEXEC, 0600);
	if (fd < 0)
		return;
	size_t size = sizeof(struct slot) * SLOTS;
	void *map = ftruncate(fd, size) == 0
		? mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) : MAP_FAILED;
	close(fd);
	if (map != MAP_FAILED)
		slots = map;
}

enum { PORT_IN, PORT_OUT, PORT_SLOT, PORT_DELAY, N_PORTS };

struct instance {
	LADSPA_Data *ports[N_PORTS];
};

static LADSPA_Handle instantiate(const LADSPA_Descriptor *descriptor, unsigned long rate)
{
	(void)descriptor;
	(void)rate;
	struct instance *instance = calloc(1, sizeof(*instance));
	map_slots();
	return instance;
}

static void connect_port(LADSPA_Handle handle, unsigned long port, LADSPA_Data *data)
{
	if (port < N_PORTS)
		((struct instance *)handle)->ports[port] = data;
}

static void run(LADSPA_Handle handle, unsigned long samples)
{
	struct instance *instance = handle;
	memmove(instance->ports[PORT_OUT], instance->ports[PORT_IN], samples * sizeof(LADSPA_Data));
	int index = instance->ports[PORT_SLOT] ? (int)*instance->ports[PORT_SLOT] : -1;
	if (slots && index >= 0 && index < SLOTS) {
		prctl(PR_GET_NAME, slots[index].thread);
		__atomic_add_fetch(&slots[index].samples, samples, __ATOMIC_RELAXED);
	}
	float delay = instance->ports[PORT_DELAY] ? *instance->ports[PORT_DELAY] : 0;
	if (delay > 0) {
		struct timespec pause = { 0, (long)(delay * 1e6f) };
		while (nanosleep(&pause, &pause) != 0)
			;
	}
}

static void cleanup(LADSPA_Handle handle)
{
	free(handle);
}

static const LADSPA_PortDescriptor PORTS[N_PORTS] = {
	LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
	LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
	LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
	LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
};
static const char *const NAMES[N_PORTS] = { "In", "Out", "Slot", "Delay (ms)" };
static const LADSPA_PortRangeHint HINTS[N_PORTS] = {
	{ 0, 0, 0 }, { 0, 0, 0 },
	{ LADSPA_HINT_BOUNDED_BELOW | LADSPA_HINT_BOUNDED_ABOVE | LADSPA_HINT_INTEGER | LADSPA_HINT_DEFAULT_0,
	  0, SLOTS - 1 },
	{ LADSPA_HINT_BOUNDED_BELOW | LADSPA_HINT_BOUNDED_ABOVE | LADSPA_HINT_DEFAULT_0, 0, 100 },
};

static const LADSPA_Descriptor PROBE = {
	.UniqueID = 4270101, .Label = "test_probe", .Name = "test_probe", .Maker = "BigSound tests",
	.Copyright = "GPL-3.0-or-later", .PortCount = N_PORTS, .PortDescriptors = PORTS,
	.PortNames = NAMES, .PortRangeHints = HINTS, .instantiate = instantiate,
	.connect_port = connect_port, .run = run, .cleanup = cleanup,
};

const LADSPA_Descriptor *ladspa_descriptor(unsigned long index)
{
	return index == 0 ? &PROBE : NULL;
}
