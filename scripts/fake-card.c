/* fake-card: a sound card with profiles and sockets, for the GUI test.
 *
 * Exports a SPA device to a private PipeWire the way a session manager does
 * for a real card: EnumProfile, Profile, EnumRoute and Route params (and a
 * Bluetooth card's codec), and a null sink or source per profile device,
 * named after the card by device.id and card.profile.device. Writes are kept
 * and read back, so a test sees what the app asked for in pw-dump. No sound
 * reaches any hardware. SIGUSR1 makes the card's last profile unavailable, as
 * a receiver turned off does, and a second one brings it back.
 *
 *   fake-card internal|hdmi|bluetooth|ports [portless|recording]
 *
 * With "recording" the sources are audiotestsrc nodes a client can record,
 * which needs PipeWire's context.spa-libs to map audiotestsrc; a
 * null-audio-sink made a source fails to start.
 */
#include <signal.h>
#include <stdio.h>
#include <string.h>

#include <pipewire/pipewire.h>
#include <spa/monitor/device.h>
#include <spa/monitor/utils.h>
#include <spa/param/audio/iec958.h>
#include <spa/param/audio/raw-types.h>
#include <spa/param/bluetooth/audio.h>
#include <spa/param/param.h>
#include <spa/param/profile.h>
#include <spa/param/props.h>
#include <spa/param/route.h>
#include <spa/pod/builder.h>
#include <spa/pod/iter.h>
#include <spa/pod/parser.h>
#include <spa/utils/result.h>

#define MAX_CHANNELS 8

struct socket {
	const char *name, *description;
	enum spa_direction direction;
	int device;               /* the profile device it belongs to */
	int profiles[3], n_profiles;
	bool plugged;
	bool passthrough;         /* HDMI: offers iec958 formats */
};

struct profile {
	const char *name, *description;
	int sinks, sources;
	int channels;             /* of the sink */
	const char *suffix;       /* node name suffix */
	uint32_t codecs[3], n_codecs;
};

struct kind {
	const char *name, *description, *api, *bus, *form_factor, *mixer, *nick;
	struct profile profiles[3];
	int n_profiles, initial;
	struct socket sockets[4];
	int n_sockets;
};

static const struct kind KINDS[] = {
	{ "internal", "Áudio interno", "alsa", "pci", "internal", "Realtek ALC257", NULL,
	  { { "off", "Desligado", 0, 0, 0, NULL, {0}, 0 },
	    { "output:analog-stereo+input:analog-stereo", "Estéreo analógico duplex", 1, 1, 2, "analog-stereo", {0}, 0 },
	    { "output:analog-stereo", "Saída estéreo analógica", 1, 0, 2, "analog-stereo", {0}, 0 } },
	  3, 1,
	  { { "analog-output-speaker", "Alto-falantes", SPA_DIRECTION_OUTPUT, 0, {1, 2}, 2, true, false },
	    { "analog-output-headphones", "Fones de ouvido", SPA_DIRECTION_OUTPUT, 0, {1, 2}, 2, false, false },
	    { "analog-input-internal-mic", "Microfone interno", SPA_DIRECTION_INPUT, 1, {1}, 1, true, false },
	    { "analog-input-mic", "Microfone", SPA_DIRECTION_INPUT, 1, {1}, 1, true, false } },
	  4 },
	{ "hdmi", "TU116 High Definition Audio Controller", "alsa", "pci", NULL, "Nvidia GPU 99 HDMI/DP", "AVR-X1700H",
	  { { "off", "Desligado", 0, 0, 0, NULL, {0}, 0 },
	    { "output:hdmi-stereo", "Estéreo digital (HDMI)", 1, 0, 2, "hdmi-stereo", {0}, 0 },
	    { "output:hdmi-surround", "Surround 5.1 digital (HDMI)", 1, 0, 6, "hdmi-surround", {0}, 0 } },
	  3, 1,
	  { { "hdmi-output-0", "HDMI / DisplayPort", SPA_DIRECTION_OUTPUT, 0, {1, 2}, 2, true, true } },
	  1 },
	{ "bluetooth", "WH-1000XM4", "bluez5", "bluetooth", "headphone", NULL, NULL,
	  { { "off", "Desligado", 0, 0, 0, NULL, {0}, 0 },
	    { "a2dp-sink", "Alta fidelidade (A2DP)", 1, 0, 2, "1",
	      { SPA_BLUETOOTH_AUDIO_CODEC_SBC, SPA_BLUETOOTH_AUDIO_CODEC_AAC, SPA_BLUETOOTH_AUDIO_CODEC_LDAC }, 3 },
	    { "headset-head-unit", "Chamada com microfone (HFP)", 1, 1, 1, "0",
	      { SPA_BLUETOOTH_AUDIO_CODEC_CVSD, SPA_BLUETOOTH_AUDIO_CODEC_MSBC }, 2 } },
	  3, 1,
	  { { "headset-output", "Fone", SPA_DIRECTION_OUTPUT, 0, {1, 2}, 2, true, false },
	    { "headset-input", "Microfone do fone", SPA_DIRECTION_INPUT, 1, {2}, 1, true, false } },
	  2 },
	/* Two sockets on one output, one named as ALSA's card profiles name
	 * ports, one as a UCM configuration does. */
	{ "ports", "Áudio com dois conectores", "alsa", "pci", NULL, NULL, NULL,
	  { { "off", "Desligado", 0, 0, 0, NULL, {0}, 0 },
	    { "output:analog-stereo", "Saída estéreo analógica", 1, 0, 2, "analog-stereo", {0}, 0 } },
	  2, 1,
	  { { "analog-output-headphones", "Fones de ouvido", SPA_DIRECTION_OUTPUT, 0, {1}, 1, true, false },
	    { "[Out] Headphones", "Fones de ouvido (UCM)", SPA_DIRECTION_OUTPUT, 0, {1}, 1, true, false } },
	  2 },
};

static const char *codec_name(uint32_t codec)
{
	switch (codec) {
	case SPA_BLUETOOTH_AUDIO_CODEC_SBC: return "SBC";
	case SPA_BLUETOOTH_AUDIO_CODEC_AAC: return "AAC";
	case SPA_BLUETOOTH_AUDIO_CODEC_LDAC: return "LDAC";
	case SPA_BLUETOOTH_AUDIO_CODEC_CVSD: return "CVSD";
	case SPA_BLUETOOTH_AUDIO_CODEC_MSBC: return "mSBC";
	default: return "?";
	}
}

/* What the person set on one socket. */
struct level {
	float volumes[MAX_CHANNELS];
	bool mute;
	int64_t latency;
	bool save;            /* the last write asked the session manager to keep it */
	uint32_t codecs[8], n_codecs;
};

struct card {
	struct spa_device device;
	struct spa_hook_list hooks;
	struct spa_param_info params[6];
	struct pw_main_loop *loop;
	struct pw_core *core;
	struct pw_proxy *proxy;
	struct spa_hook proxy_listener;
	struct spa_source *sockets_up;
	const struct kind *kind;
	uint32_t global;
	int profile;
	int active[2];            /* socket in use per profile device */
	struct level levels[4];
	uint32_t codec;
	struct pw_proxy *nodes[2];
	bool last_unavailable;    /* the last profile cannot be used now */
	bool portless;            /* the nodes made next have no ports */
	bool recording;           /* the sources are audiotestsrc nodes */
};

static int channels_of(struct card *card, int device)
{
	const struct profile *profile = &card->kind->profiles[card->profile];
	if (device == 0)
		return profile->channels;
	return strcmp(card->kind->api, "bluez5") == 0 ? 1 : 2;
}

static void positions(int channels, uint32_t *out)
{
	static const uint32_t surround[] = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR,
		SPA_AUDIO_CHANNEL_FC, SPA_AUDIO_CHANNEL_LFE, SPA_AUDIO_CHANNEL_RL, SPA_AUDIO_CHANNEL_RR };
	if (channels == 1)
		out[0] = SPA_AUDIO_CHANNEL_MONO;
	else
		memcpy(out, surround, channels * sizeof(uint32_t));
}

static bool in_profile(const struct socket *socket, int profile)
{
	for (int i = 0; i < socket->n_profiles; i++)
		if (socket->profiles[i] == profile)
			return true;
	return false;
}

static struct spa_pod *build_profile(struct spa_pod_builder *b, struct card *card, uint32_t id, int index)
{
	const struct profile *p = &card->kind->profiles[index];
	bool available = !(card->last_unavailable && index == card->kind->n_profiles - 1);
	struct spa_pod_frame f[3];
	spa_pod_builder_push_object(b, &f[0], SPA_TYPE_OBJECT_ParamProfile, id);
	spa_pod_builder_add(b,
		SPA_PARAM_PROFILE_index, SPA_POD_Int(index),
		SPA_PARAM_PROFILE_name, SPA_POD_String(p->name),
		SPA_PARAM_PROFILE_description, SPA_POD_String(p->description),
		SPA_PARAM_PROFILE_available,
		SPA_POD_Id(available ? SPA_PARAM_AVAILABILITY_yes : SPA_PARAM_AVAILABILITY_no),
		SPA_PARAM_PROFILE_priority, SPA_POD_Int(index == 0 ? 0 : 100 - index), 0);
	spa_pod_builder_prop(b, SPA_PARAM_PROFILE_classes, 0);
	spa_pod_builder_push_struct(b, &f[1]);
	spa_pod_builder_int(b, (p->sinks > 0) + (p->sources > 0));
	if (p->sinks > 0)
		spa_pod_builder_add_struct(b, SPA_POD_String("Audio/Sink"), SPA_POD_Int(p->sinks));
	if (p->sources > 0)
		spa_pod_builder_add_struct(b, SPA_POD_String("Audio/Source"), SPA_POD_Int(p->sources));
	spa_pod_builder_pop(b, &f[1]);
	return spa_pod_builder_pop(b, &f[0]);
}

static struct spa_pod *build_route(struct spa_pod_builder *b, struct card *card, uint32_t id, int index)
{
	const struct socket *s = &card->kind->sockets[index];
	struct level *level = &card->levels[index];
	struct spa_pod_frame f[2];
	spa_pod_builder_push_object(b, &f[0], SPA_TYPE_OBJECT_ParamRoute, id);
	spa_pod_builder_add(b,
		SPA_PARAM_ROUTE_index, SPA_POD_Int(index),
		SPA_PARAM_ROUTE_direction, SPA_POD_Id(s->direction),
		SPA_PARAM_ROUTE_name, SPA_POD_String(s->name),
		SPA_PARAM_ROUTE_description, SPA_POD_String(s->description),
		SPA_PARAM_ROUTE_priority, SPA_POD_Int(100 - index),
		SPA_PARAM_ROUTE_available, SPA_POD_Id(s->plugged ? SPA_PARAM_AVAILABILITY_yes : SPA_PARAM_AVAILABILITY_no), 0);
	if (id == SPA_PARAM_EnumRoute) {
		int device = s->device;
		spa_pod_builder_add(b,
			SPA_PARAM_ROUTE_profiles, SPA_POD_Array(sizeof(int), SPA_TYPE_Int, s->n_profiles, s->profiles),
			SPA_PARAM_ROUTE_devices, SPA_POD_Array(sizeof(int), SPA_TYPE_Int, 1, &device), 0);
	} else {
		int channels = channels_of(card, s->device);
		uint32_t map[MAX_CHANNELS];
		positions(channels, map);
		spa_pod_builder_add(b,
			SPA_PARAM_ROUTE_device, SPA_POD_Int(s->device),
			SPA_PARAM_ROUTE_profile, SPA_POD_Int(card->profile),
			SPA_PARAM_ROUTE_save, SPA_POD_Bool(level->save), 0);
		spa_pod_builder_prop(b, SPA_PARAM_ROUTE_props, 0);
		spa_pod_builder_push_object(b, &f[1], SPA_TYPE_OBJECT_Props, SPA_PARAM_Route);
		spa_pod_builder_add(b,
			SPA_PROP_mute, SPA_POD_Bool(level->mute),
			SPA_PROP_channelVolumes, SPA_POD_Array(sizeof(float), SPA_TYPE_Float, channels, level->volumes),
			SPA_PROP_channelMap, SPA_POD_Array(sizeof(uint32_t), SPA_TYPE_Id, channels, map),
			SPA_PROP_volumeBase, SPA_POD_Float(1.0f),
			SPA_PROP_latencyOffsetNsec, SPA_POD_Long(level->latency), 0);
		if (s->passthrough)
			spa_pod_builder_add(b, SPA_PROP_iec958Codecs,
				SPA_POD_Array(sizeof(uint32_t), SPA_TYPE_Id, level->n_codecs, level->codecs), 0);
		spa_pod_builder_pop(b, &f[1]);
	}
	return spa_pod_builder_pop(b, &f[0]);
}

static struct spa_pod *build_codecs(struct spa_pod_builder *b, struct card *card, uint32_t id)
{
	const struct profile *p = &card->kind->profiles[card->profile];
	struct spa_pod_frame f[2];
	if (id == SPA_PARAM_Props)
		return spa_pod_builder_add_object(b, SPA_TYPE_OBJECT_Props, id,
			SPA_PROP_bluetoothAudioCodec, SPA_POD_Id(card->codec));
	spa_pod_builder_push_object(b, &f[0], SPA_TYPE_OBJECT_PropInfo, id);
	spa_pod_builder_add(b,
		SPA_PROP_INFO_id, SPA_POD_Id(SPA_PROP_bluetoothAudioCodec),
		SPA_PROP_INFO_name, SPA_POD_String("Bluetooth audio codec"),
		SPA_PROP_INFO_type, SPA_POD_CHOICE_ENUM_Int(p->n_codecs + 1, (int)p->codecs[0],
			(int)p->codecs[0], (int)p->codecs[1], (int)p->codecs[2]), 0);
	spa_pod_builder_prop(b, SPA_PROP_INFO_labels, 0);
	spa_pod_builder_push_struct(b, &f[1]);
	for (uint32_t i = 0; i < p->n_codecs; i++) {
		spa_pod_builder_int(b, (int)p->codecs[i]);
		spa_pod_builder_string(b, codec_name(p->codecs[i]));
	}
	spa_pod_builder_pop(b, &f[1]);
	return spa_pod_builder_pop(b, &f[0]);
}

static void emit_param(struct card *card, int seq, uint32_t id, uint32_t index, struct spa_pod *param)
{
	struct spa_result_device_params result = { .id = id, .index = index, .next = index + 1, .param = param };
	spa_device_emit_result(&card->hooks, seq, 0, SPA_RESULT_TYPE_DEVICE_PARAMS, &result);
}

static int card_enum_params(void *object, int seq, uint32_t id, uint32_t start, uint32_t num,
		const struct spa_pod *filter SPA_UNUSED)
{
	struct card *card = object;
	const struct kind *k = card->kind;
	uint8_t buffer[4096];
	uint32_t count = 0;
	for (uint32_t index = start; count < num; index++) {
		struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
		struct spa_pod *param = NULL;
		switch (id) {
		case SPA_PARAM_EnumProfile:
			if (index >= (uint32_t)k->n_profiles)
				return 0;
			param = build_profile(&b, card, id, index);
			break;
		case SPA_PARAM_Profile:
			if (index > 0)
				return 0;
			param = build_profile(&b, card, id, card->profile);
			break;
		case SPA_PARAM_EnumRoute:
			if (index >= (uint32_t)k->n_sockets)
				return 0;
			param = build_route(&b, card, id, index);
			break;
		case SPA_PARAM_Route: {
			/* The socket in use on each profile device the profile has. */
			const struct profile *p = &k->profiles[card->profile];
			int devices = (p->sinks > 0) + (p->sources > 0);
			if (index >= (uint32_t)devices)
				return 0;
			int device = p->sinks > 0 ? (int)index : 1;
			param = build_route(&b, card, id, card->active[device]);
			break;
		}
		case SPA_PARAM_PropInfo:
		case SPA_PARAM_Props:
			if (index > 0 || k->profiles[card->profile].n_codecs == 0)
				return 0;
			param = build_codecs(&b, card, id);
			break;
		default:
			return -ENOENT;
		}
		emit_param(card, seq, id, index, param);
		count++;
	}
	return 0;
}

/* Tell the server which params changed: their serial flips, the others keep
 * theirs, so a session manager watching EnumProfile does not pick a profile
 * again whenever a volume moves. */
static void emit_info(struct card *card, bool props, uint32_t changed)
{
	const struct kind *k = card->kind;
	struct spa_dict_item items[8];
	uint32_t n = 0;
	items[n++] = SPA_DICT_ITEM_INIT(PW_KEY_MEDIA_CLASS, "Audio/Device");
	items[n++] = SPA_DICT_ITEM_INIT(PW_KEY_DEVICE_API, k->api);
	items[n++] = SPA_DICT_ITEM_INIT(PW_KEY_DEVICE_DESCRIPTION, k->description);
	items[n++] = SPA_DICT_ITEM_INIT(PW_KEY_DEVICE_BUS, k->bus);
	if (k->form_factor)
		items[n++] = SPA_DICT_ITEM_INIT(PW_KEY_DEVICE_FORM_FACTOR, k->form_factor);
	if (k->mixer)
		items[n++] = SPA_DICT_ITEM_INIT("alsa.mixer_name", k->mixer);
	struct spa_dict dict = SPA_DICT_INIT(items, n);
	struct spa_device_info info = SPA_DEVICE_INFO_INIT();
	info.change_mask = SPA_DEVICE_CHANGE_MASK_PARAMS | (props ? SPA_DEVICE_CHANGE_MASK_PROPS : 0);
	info.props = &dict;
	for (int i = 0; i < 6; i++)
		if (changed & (1u << i))
			card->params[i].flags ^= SPA_PARAM_INFO_SERIAL;
	info.params = card->params;
	info.n_params = 6;
	spa_device_emit_info(&card->hooks, &info);
}

static void make_nodes(struct card *card)
{
	const struct kind *k = card->kind;
	const struct profile *p = &k->profiles[card->profile];
	for (int device = 0; device < 2; device++) {
		if (card->nodes[device]) {
			pw_proxy_destroy(card->nodes[device]);
			card->nodes[device] = NULL;
		}
		bool sink = device == 0;
		if ((sink ? p->sinks : p->sources) == 0)
			continue;
		char name[128], description[128], position[64] = "", global[16], profile_device[8];
		uint32_t map[MAX_CHANNELS];
		int channels = channels_of(card, device);
		positions(channels, map);
		for (int i = 0; i < channels; i++) {
			strcat(position, i ? "," : "");
			strcat(position, spa_type_audio_channel_to_short_name(map[i]));
		}
		snprintf(name, sizeof(name), "%s_%s.fake_%s.%s", strcmp(k->api, "bluez5") ? "alsa" : "bluez",
			sink ? "output" : "input", k->name, p->suffix);
		snprintf(description, sizeof(description), "%s %s", k->description, p->description);
		snprintf(global, sizeof(global), "%u", card->global);
		snprintf(profile_device, sizeof(profile_device), "%d", device);
		struct pw_properties *props = pw_properties_new(
			"factory.name", "support.null-audio-sink",
			PW_KEY_NODE_NAME, name,
			PW_KEY_NODE_DESCRIPTION, description,
			PW_KEY_MEDIA_CLASS, sink ? "Audio/Sink" : "Audio/Source",
			PW_KEY_DEVICE_ID, global,
			"card.profile.device", profile_device,
			PW_KEY_DEVICE_API, k->api,
			NULL);
		pw_properties_setf(props, SPA_KEY_AUDIO_POSITION, "[ %s ]", position);
		if (k->nick && sink)
			pw_properties_set(props, PW_KEY_NODE_NICK, k->nick);
		if (k->form_factor)
			pw_properties_set(props, PW_KEY_DEVICE_FORM_FACTOR, k->form_factor);
		/* A driver node has no ports, and without device.api BigSound
		 * leaves it alone. */
		if (card->recording && !sink) {
			pw_properties_set(props, "factory.name", "audiotestsrc");
			pw_properties_set(props, PW_KEY_NODE_DRIVER, "true");
		}
		if (card->portless) {
			pw_properties_set(props, "factory.name", "support.node.driver");
			pw_properties_set(props, PW_KEY_DEVICE_API, NULL);
		}
		card->nodes[device] = pw_core_create_object(card->core,
			card->portless ? "spa-node-factory" : "adapter", PW_TYPE_INTERFACE_Node,
			PW_VERSION_NODE, &props->dict, 0);
		pw_properties_free(props);
	}
}

/* Where the sockets start on a profile: the first plugged one of each device. */
static void choose_sockets(struct card *card)
{
	for (int device = 0; device < 2; device++)
		for (int i = card->kind->n_sockets - 1; i >= 0; i--) {
			const struct socket *s = &card->kind->sockets[i];
			if (s->device == device && in_profile(s, card->profile) && s->plugged)
				card->active[device] = i;
		}
}

static void read_level(struct card *card, int index, const struct spa_pod *props)
{
	struct level *level = &card->levels[index];
	const struct spa_pod_object *object = (const struct spa_pod_object *)props;
	const struct spa_pod_prop *prop;
	SPA_POD_OBJECT_FOREACH(object, prop) {
		switch (prop->key) {
		case SPA_PROP_mute:
			spa_pod_get_bool(&prop->value, &level->mute);
			break;
		case SPA_PROP_channelVolumes: {
			/* One value sets every channel, as a card does. */
			uint32_t n = spa_pod_copy_array(&prop->value, SPA_TYPE_Float, level->volumes, MAX_CHANNELS);
			for (uint32_t c = n; n == 1 && c < MAX_CHANNELS; c++)
				level->volumes[c] = level->volumes[0];
			break;
		}
		case SPA_PROP_latencyOffsetNsec:
			spa_pod_get_long(&prop->value, &level->latency);
			break;
		case SPA_PROP_iec958Codecs:
			level->n_codecs = spa_pod_copy_array(&prop->value, SPA_TYPE_Id, level->codecs, 8);
			break;
		}
	}
}

static int card_set_param(void *object, uint32_t id, uint32_t flags SPA_UNUSED, const struct spa_pod *param)
{
	struct card *card = object;
	int index = -1, device = -1;
	const struct spa_pod *props = NULL;
	uint32_t codec = 0, changed;
	bool save = false;
	switch (id) {
	case SPA_PARAM_Profile:
		if (spa_pod_parse_object(param, SPA_TYPE_OBJECT_ParamProfile, NULL,
				SPA_PARAM_PROFILE_index, SPA_POD_Int(&index)) < 0
				|| index < 0 || index >= card->kind->n_profiles)
			return -EINVAL;
		card->profile = index;
		card->portless = false;
		printf("fake-card %s: profile %d\n", card->kind->name, index);
		fflush(stdout);
		if (card->kind->profiles[index].n_codecs > 0)
			card->codec = card->kind->profiles[index].codecs[card->kind->profiles[index].n_codecs - 1];
		choose_sockets(card);
		make_nodes(card);
		changed = 1u << 1 | 1u << 3 | 1u << 4 | 1u << 5;
		break;
	case SPA_PARAM_Route:
		if (spa_pod_parse_object(param, SPA_TYPE_OBJECT_ParamRoute, NULL,
				SPA_PARAM_ROUTE_index, SPA_POD_Int(&index),
				SPA_PARAM_ROUTE_device, SPA_POD_Int(&device),
				SPA_PARAM_ROUTE_props, SPA_POD_OPT_Pod(&props),
				SPA_PARAM_ROUTE_save, SPA_POD_OPT_Bool(&save)) < 0
				|| index < 0 || index >= card->kind->n_sockets || device < 0 || device > 1)
			return -EINVAL;
		card->active[device] = index;
		card->levels[index].save = save;
		if (props)
			read_level(card, index, props);
		changed = 1u << 3;
		break;
	case SPA_PARAM_Props:
		if (spa_pod_parse_object(param, SPA_TYPE_OBJECT_Props, NULL,
				SPA_PROP_bluetoothAudioCodec, SPA_POD_Id(&codec)) < 0)
			return -EINVAL;
		card->codec = codec;
		changed = 1u << 5;
		break;
	default:
		return -ENOENT;
	}
	emit_info(card, false, changed);
	return 0;
}

static int card_add_listener(void *object, struct spa_hook *listener,
		const struct spa_device_events *events, void *data)
{
	struct card *card = object;
	struct spa_hook_list save;
	spa_hook_list_isolate(&card->hooks, &save, listener, events, data);
	emit_info(card, true, 0);
	spa_hook_list_join(&card->hooks, &save);
	return 0;
}

static int card_sync(void *object, int seq)
{
	struct card *card = object;
	spa_device_emit_result(&card->hooks, seq, 0, 0, NULL);
	return 0;
}

static const struct spa_device_methods METHODS = {
	SPA_VERSION_DEVICE_METHODS,
	.add_listener = card_add_listener,
	.sync = card_sync,
	.enum_params = card_enum_params,
	.set_param = card_set_param,
};

static void on_sockets_up(void *data, uint64_t expirations SPA_UNUSED)
{
	emit_info(data, false, 1u << 3);
}

static void on_bound(void *data, uint32_t global)
{
	struct card *card = data;
	card->global = global;
	make_nodes(card);
	/* A card's sockets come up a moment after the card, once the session
	 * manager follows it, and it restores their levels then. */
	struct timespec soon = { .tv_nsec = 300000000 };
	pw_loop_update_timer(pw_main_loop_get_loop(card->loop), card->sockets_up, &soon, NULL, false);
	printf("fake-card %s: device %u\n", card->kind->name, global);
	fflush(stdout);
}

static const struct pw_proxy_events PROXY_EVENTS = { PW_VERSION_PROXY_EVENTS, .bound = on_bound };

static void on_availability_signal(void *data, int signal_number SPA_UNUSED)
{
	struct card *card = data;
	card->last_unavailable = !card->last_unavailable;
	emit_info(card, false, 1u << 0 | 1u << 1);
}

int main(int argc, char *argv[])
{
	static struct card card;
	for (size_t i = 0; (argc == 2 || argc == 3) && i < SPA_N_ELEMENTS(KINDS); i++)
		if (strcmp(argv[1], KINDS[i].name) == 0)
			card.kind = &KINDS[i];
	card.portless = argc == 3 && strcmp(argv[2], "portless") == 0;
	card.recording = argc == 3 && strcmp(argv[2], "recording") == 0;
	if (!card.kind || (argc == 3 && !card.portless && !card.recording)) {
		fprintf(stderr, "usage: fake-card internal|hdmi|bluetooth|ports [portless|recording]\n");
		return 2;
	}
	pw_init(&argc, &argv);
	card.loop = pw_main_loop_new(NULL);
	struct pw_context *context = pw_context_new(pw_main_loop_get_loop(card.loop), NULL, 0);
	card.core = pw_context_connect(context, NULL, 0);
	if (!card.core) {
		fprintf(stderr, "fake-card: no PipeWire\n");
		return 1;
	}
	spa_hook_list_init(&card.hooks);
	card.device.iface = SPA_INTERFACE_INIT(SPA_TYPE_INTERFACE_Device, SPA_VERSION_DEVICE, &METHODS, &card);
	uint32_t ids[6] = { SPA_PARAM_EnumProfile, SPA_PARAM_Profile, SPA_PARAM_EnumRoute,
		SPA_PARAM_Route, SPA_PARAM_PropInfo, SPA_PARAM_Props };
	for (int i = 0; i < 6; i++)
		card.params[i] = SPA_PARAM_INFO(ids[i], i == 1 || i == 3 || i == 5
			? SPA_PARAM_INFO_READWRITE : SPA_PARAM_INFO_READ);
	for (int i = 0; i < 4; i++) {
		for (int c = 0; c < MAX_CHANNELS; c++)
			card.levels[i].volumes[c] = 0.4f;
		card.levels[i].codecs[0] = SPA_AUDIO_IEC958_CODEC_PCM;
		card.levels[i].codecs[1] = SPA_AUDIO_IEC958_CODEC_AC3;
		card.levels[i].n_codecs = 2;
	}
	card.profile = card.kind->initial;
	const struct profile *p = &card.kind->profiles[card.profile];
	card.codec = p->n_codecs ? p->codecs[0] : 0;
	choose_sockets(&card);

	struct pw_properties *props = pw_properties_new(
		PW_KEY_MEDIA_CLASS, "Audio/Device",
		PW_KEY_DEVICE_API, card.kind->api,
		PW_KEY_DEVICE_DESCRIPTION, card.kind->description,
		PW_KEY_DEVICE_BUS, card.kind->bus,
		NULL);
	pw_properties_setf(props, PW_KEY_DEVICE_NAME, "fake_card.%s", card.kind->name);
	if (card.kind->form_factor)
		pw_properties_set(props, PW_KEY_DEVICE_FORM_FACTOR, card.kind->form_factor);
	if (card.kind->mixer)
		pw_properties_set(props, "alsa.mixer_name", card.kind->mixer);
	card.proxy = pw_core_export(card.core, SPA_TYPE_INTERFACE_Device, &props->dict, &card.device, 0);
	pw_properties_free(props);
	if (!card.proxy) {
		fprintf(stderr, "fake-card: export failed\n");
		return 1;
	}
	card.sockets_up = pw_loop_add_timer(pw_main_loop_get_loop(card.loop), on_sockets_up, &card);
	pw_loop_add_signal(pw_main_loop_get_loop(card.loop), SIGUSR1, on_availability_signal, &card);
	pw_proxy_add_listener(card.proxy, &card.proxy_listener, &PROXY_EVENTS, &card);
	pw_main_loop_run(card.loop);
	return 0;
}
