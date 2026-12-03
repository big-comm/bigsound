-- BigSound
--
-- Loads BigSound's filter graph (the "bigsound.filter-graph" section of
-- 80-bigsound.conf) into the converter of every ALSA and Bluetooth output
-- while processing is on, sets its controls, and unloads it while
-- processing is off. No other program writes graphs or controls to these
-- converters. What each output takes comes from the "bigsound-devices"
-- metadata (subject 0), which only BigSound's writers write, under the lock
-- of its files (this script writes only its fault marks, see below), and
-- WirePlumber keeps in its state directory across restarts:
--
--   enabled      = true | false
--   device.<key> = { "graph": "chain" | "original" | "limiter",
--                    "model": <head model>, "azimuth": <degrees>,
--                    "elevation": <degrees>,
--                    "params": { "<node>:<control>": <value>, ... },
--                    "chosen": true | "automatic": <profile> }
--   output.<node.name> = { "headphone": <bool>, "recording": <bool> }
--
-- Its voice.program.* entries are voice-cleanup.lua's; the Clearer voice filter (see
-- below) loads while one is "1".
--
-- Until that state is loaded no converter is touched; the nodes seen before
-- are handled once it is. Without the `enabled` entry processing is off.
--
-- Automatic is decided here: an output plays the profile of the last
-- rule of the "bigsound.rules" section that matches it, as the section
-- "bigsound.profiles" renders it, unless its entry was chosen by the
-- person ("chosen") or was written for the profile the rules pick now
-- ("automatic"), which it plays instead. The `output.` entry says what the
-- person told of the output: a headphone, or a device they record or
-- stream with.
--
-- <key> names an output: its node.name, then "::" and the name of the
-- Route its card plays it through
-- ("alsa_output.pci-0000_00_1f.3.analog-stereo::analog-output-headphones"),
-- or the node.name alone when the card has no Route for it. pipewire-pulse
-- names the same Route the sink's active port, so the key is the
-- "<sink>::<active port>" a Pulse client builds; a jack switch on one sink
-- changes it, and the output takes the entry of its new key.
--
-- "chain" is the section's graph holding the impulse responses of one head
-- model (the "bigsound.hrtf-models" section, or "sofa:<sha256>" for a SOFA
-- file the person loaded) at one speaker angle of "bigsound.hrtf-angles",
-- in the entry's "voicing", or none without one; another model, angle or
-- voicing loads the graph again. A graph loaded starts from
-- the controls in its text, so the entry's controls follow in a second
-- update from the same callback: PipeWire drops controls sent in the update
-- that loads the graph. After that only the controls that changed are sent,
-- and the gains of the HRTF mixers move in steps (see CROSSFADE): a mixer
-- whose gains jump clicks. "original" (Original sound) leaves the converter
-- without a graph and sends nothing to it; "limiter" loads the
-- "bigsound.limiter-graph" section, BigLoud alone, with the controls of
-- its text. An output without an entry or profile gets the section's
-- graph as it is.
--
-- The "bigsound.device-caps" section bounds what the graph of an output
-- holds, by its device.api, whatever its entry or profile says: the
-- controls sent stay within its "max" and "min", and Original sound loads
-- its "original" graph; a Bluetooth output keeps its limiter on, at most at
-- -1.5 dB, and in Original sound the limiter graph. The script publishes the
-- section in the "bigsound" metadata as "device-caps".
--
-- An echo canceler's reference stream gets the graph as well: it captures
-- an output's monitor, which carries the sound before the output's graph,
-- so without it the canceler subtracts an echo the speakers never played.
-- It takes the entry of the output it is linked to, or of the default sink
-- while it is linked to none (another filter's sink, or nothing yet).
--
-- PipeWire keeps a converter's graph when WirePlumber stops. A node seen
-- for the first time while processing is off, or in Original sound, has its
-- graph taken out whether or not this script loaded one.
--
-- Once the default sink's graph is applied, the script tells in the
-- "bigsound" metadata which output that is and what it holds:
--
--   listening = { "key": <key>, "description": <node.description>,
--                 "graph": <id>, "automatic": <profile>,
--                 "fault": <label> }
--
-- where the id is the graph loaded, "<model>@<azimuth>,<elevation>" or
-- "limiter", "original" for none, or "off" while processing is off, and
-- the profile is the one Automatic picks for that output, whatever it
-- plays; "fault" names a failed plugin its graph would hold (see below).
-- The entry is absent while the default sink is no ALSA or Bluetooth
-- output.
--
-- The microphones have a switch of their own: while the `microphone`
-- entry is "1", every ALSA microphone gets a graph of the
-- "bigsound.capture-graphs" section in its converter, then the controls
-- of its entry, keyed like an output's by its node.name and Route, or of
-- the `capture` entry every microphone without one of its own plays:
--
--   microphone    = "1"
--   capture       = <entry>
--   capture.<key> = <entry>
--   <entry> = { "graph": "voice" | "original", "model": <model>,
--               "params": { "<node>:<control>": <value>, ... },
--               "canceller": { "<node>:<control>": <value>, ... },
--               "fallback": <word> }
--
-- The microphone app writes these from its settings, under the lock of
-- BigSound's files. "voice" loads the section's graph of the model (its
-- "default" for none or one unknown here) for the microphone's channels:
-- one, or two mixed down, filtered once and copied back to both.
-- "original", and a microphone of other channels, get no graph. A
-- microphone without an entry of its own plays the graph of the last rule
-- of "bigsound.capture-rules" that matches it, else the graph of
-- `capture`, else "voice" with the controls of its text. While the switch
-- is off no microphone's converter is touched, except to take out a graph
-- this script loaded. The "bigsound" metadata tells what each holds, and
-- has no such entry while the switch is off:
--
--   capturing = { "<key>": { "graph": "voice" | "original",
--                            "model": <model>, "fault": <label>,
--                            "canceller": true, "fallback": <word> }, ... }
--
-- where "canceller" says the echo canceler's converter holds the graph,
-- and "fallback" is the entry's: why its graph is not the one the person
-- chose (Only my voice without VoxLock's plugin or a recorded voice plays
-- the noise filter alone).
--
-- The script hosts the echo canceler, libpipewire-module-echo-cancel
-- loaded inside WirePlumber with the "bigsound.echo-cancel" section's
-- arguments, as the `echo-cancel` entry asks:
--
--   echo-cancel = { "mode": "auto" | "on" | "off", "async_delay": <bool>,
--                   "track_delay": <bool>, "hb_guard": <bool>,
--                   "reference_bypass": <bool> }
--
-- "on" loads it, "auto" while the output in use can be heard: not while
-- its form factor or Route names headphones or a headset. The output is
-- the configured default sink, else the default sink, else the one of the
-- highest priority, as echo-cancel-routing.lua picks the reference; the
-- microphone it captures is the configured default source, else the
-- default source. Another output, Route or microphone reloads it, so it
-- estimates the echo's delay on the new path. It loads, unloads or reloads
-- once what it should be has held still SETTLE_MS. While it is
-- loaded its `echo-cancel-source` is the smart filter of that microphone
-- (filter.smart.target names it): every recorder of the microphone
-- records from the canceler, linked once one records
-- (echo-cancel-routing.lua). The "bigsound" metadata tells why it is
-- loaded or not:
--
--   canceller = { "loaded": <bool>, "reason": "on" | "speakers" | "off" |
--                  "headphones" | "fault" | "no-microphone" | "failed",
--                  "fault": <label> }
--
-- A microphone's graph then goes into the canceler's converter, after
-- the echo is taken out, with the entry's "canceller" controls over its
-- "params", and its own converter holds none; `capturing` tells of it
-- under the microphone's key. Once the canceler goes, the graph comes
-- back to the microphone. One graph per microphone, on one node.
--
-- Bluetooth microphones are not handled.
--
-- The script hosts the Clearer voice filter too, as the `voice-filter` entry the
-- microphone app writes asks:
--
--   voice-filter = { "model": <model>,
--                    "channels": "mono" | "stereo", "description": <text>,
--                    "params": { "<node>:<control>": <value>, ... } }
--
-- While Clearer voice sends a stream through the filter (a
-- `voice.program.` entry of "bigsound-devices" or a `voice.stream.` entry
-- of "bigsound" is "1", see voice-cleanup.lua), the script makes the sink
-- of the "bigsound.voice-filter" section, named as the entry describes it,
-- and loads libpipewire-module-filter-chain inside WirePlumber behind it,
-- with the section's arguments and the microphones' voice graph of the
-- model: mixed down to one channel for "mono", once per side for
-- "stereo", holding the entry's values of the controls it has. Another
-- model, channel mode or control loads the chain again behind the sink,
-- which keeps its streams. Without a stream sent through it, both go, and
-- so does the sink of a chain refused or not loaded: its streams play on
-- the output in use, unfiltered. It settles as the canceler does. The
-- "bigsound" metadata tells why it is loaded or not:
--
--   cleaning = { "loaded": <bool>, "reason": "chosen" | "none" |
--                "fault" | "failed", "fault": <label> }
--
-- A plugin that failed is marked in "bigsound-devices" by its LADSPA
-- label until the person runs `bigsound reset-faults`:
--
--   fault.<label> = "1"
--
-- `bigsound notify-faults` marks the plugins that leave a fault file; this
-- script marks one of a microphone's graph whose starts ended twice in a
-- row before running cleanly, as a crash of the plugin takes PipeWire
-- down and leaves no file. Whenever a microphone leaves "suspended" with
-- such a graph, the first time in a run of WirePlumber, the script counts
-- a start of each of its plugins in the "bigsound-canary" state, saved at
-- once, and takes it back CANARY_MS later; a count of two when a graph
-- loads marks the plugin instead. Counts a run left stand only when
-- PipeWire started again since. No graph holding a marked plugin loads: an output plays Som
-- original instead, a microphone no graph, and `listening` and
-- `capturing` name the plugin as "fault". A crash in the canceler takes
-- WirePlumber down instead, graph and all: it counts as the plugin
-- spa_aec_gtcrn, at each load and each start not within CANARY_MS of the
-- last, and as VoxLock beside it while its converter holds a graph of
-- VoxLock; two counts left when it loads mark it, and no canceler loads
-- while it is marked. A crash in the Clearer voice filter's chain takes WirePlumber
-- down too: its loads and starts count as VOICE_CANARY, two left when it
-- loads mark its noise model, and no chain holding a marked plugin loads.
-- VoxLock is judged first, once a run before any graph loads: two of its
-- starts left mark it, and every other count goes with its mark (see
-- blame_voxlock).
--
-- Everything is tracked by object.serial, which PipeWire never reuses, and
-- the node id is read when the node is added: a removed node no longer
-- knows its id. node.filter-graph.rules is not used: WirePlumber 0.5.18
-- keys its rule state by proxy address and keeps it after the node is
-- removed, so a device that comes back at a reused address is taken for
-- one already handled and gets no graph.

log = Log.open_topic ("s-bigsound")

-- PipeWire keeps a converter's graphs in a table of 9 indexed by order,
-- 0 to 8, and runs the highest order first; node.filter-graph.rules number
-- theirs from 0, so the two top orders are this graph's and, above it,
-- multi-output.lua's delay.
local GRAPH_KEY = "audioconvert.filter-graph.7"
-- Where earlier BigSound releases loaded this graph. A PipeWire with that
-- table writes past its end at this order, so it is cleared only in the
-- PipeWire such a release ran with (see `legacy_graph`).
local LEGACY_GRAPH_KEY = "audioconvert.filter-graph.100"
local METADATA = "bigsound"
local ENTRY = "device."
local ANSWER = "output."
-- The HRTF mixers' gains change in up to `steps` steps `interval` ms
-- apart, one step per sixteenth of the largest change: a large move of the
-- amount takes them all, a small one none.
local CROSSFADE = { controls = "^hrtf_[lr]:Gain %d$", steps = 16, interval = 15 }

local section = Conf.get_section_as_json ("bigsound.filter-graph")
if section == nil then
  log:warning ("no bigsound.filter-graph section: BigSound processes nothing")
  return
end
local graph = section:to_string ()

-- name → file prefix of each head model. The section's graph holds the
-- first model's impulse responses at the section's angle; another graph
-- takes the files of its model and angle in place of those.
local models = Conf.get_section_as_json ("bigsound.hrtf-models")
models = models and models:parse () or {}
if models [1] == nil then
  log:warning ("no bigsound.hrtf-models section: one head model only")
  models = { { name = "", hrir = "" } }
end
local prefixes = {}
for _, model in ipairs (models) do
  prefixes [model.name] = model.hrir
end
local angles = Conf.get_section_as_json ("bigsound.hrtf-angles")
angles = angles and angles:parse () or {}
if angles.azimuths == nil or angles.elevations == nil then
  log:warning ("no bigsound.hrtf-angles section: the speakers stay where the graph has them")
  angles = { azimuth = 0, elevation = 0, azimuths = {}, elevations = {} }
end
-- The files of the section's graph, as a Lua pattern: the first model's
-- prefix as plain text, every punctuation character escaped, then the
-- angle and the voicing.
local template_place = models [1].hrir:gsub ("%p", "%%%0") .. "%-az%-?%d+%-el%-?%d+%-"
local template_files = template_place .. "%a+%.wav"
local default_graph = string.format ("%s@%d,%d/%s", models [1].name,
    angles.azimuth, angles.elevation, graph:match (template_place .. "(%a+)%.wav") or "")
-- What the convolvers load for no voicing: one silent sample, which
-- PipeWire's convolver trims to nothing and then runs no transform for.
local SILENT = "/ir:48000,0"
-- The voicings BigSound has sets of, as bigsound-core's heads::VOICINGS
-- builds them: an entry is text any client may write.
local VOICINGS = { natural = true, intense = true, separated = true }
-- id → graph, filled as graphs are asked for.
local graphs = { [default_graph] = graph }

local ORIGINAL = "original"
local LIMITER = "limiter"
local limiter = Conf.get_section_as_json ("bigsound.limiter-graph")
if limiter then
  graphs [LIMITER] = limiter:to_string ()
else
  log:warning ("no bigsound.limiter-graph section: Bluetooth outputs in Original sound get the whole graph")
end

local rules = Conf.get_section_as_json ("bigsound.rules")
if rules == nil then
  log:warning ("no bigsound.rules section: an output without an entry gets the section's graph")
end
-- profile name → what an entry holds for it
local bundled = Conf.get_section_as_json ("bigsound.profiles")
bundled = bundled and bundled:parse () or {}
-- device.api → the bounds of an output's graph (see the top)
local caps = Conf.get_section_as_json ("bigsound.device-caps")
caps = caps and caps:parse () or {}
local CAPS = "device-caps"

local SWITCH = "microphone"
local CAPTURE = "capture."
local EVERY_MICROPHONE = "capture"
local CAPTURING = "capturing"
local VOICE = "voice"
-- The graph of a microphone of 1 or 2 channels, by the section's names.
local SHAPES = { "mono", "stereo" }
-- default = the model of a microphone without one, models = model →
-- shape → graph text
local capture = Conf.get_section_as_json ("bigsound.capture-graphs")
capture = capture and capture:parse (3) or {}
capture.models = capture.models or {}
if capture.models [capture.default] == nil then
  log:warning ("no default model in bigsound.capture-graphs: microphones get no graph")
end
local capture_rules = Conf.get_section_as_json ("bigsound.capture-rules")

local FAULT = "fault."
-- How long a microphone's plugins must run before their start counts as
-- clean (see the top).
local CANARY_MS = 5000
local canary = State ("bigsound-canary")
-- The label GTCRN's echo canceler writes in a fault file.
local GTCRN = "spa_aec_gtcrn"
-- The canary's count of the Clearer voice filter's starts, apart from the labels of
-- the microphones' plugins, which run in PipeWire.
local VOICE_CANARY = "voice-filter"
-- The label of VoxLock, Only my voice's plugin.
local VOXLOCK = "voxlock_native_raw"
-- The canary's count of VoxLock's starts in the canceler's converter,
-- which runs in WirePlumber as GTCRN does.
local CANCELER_VOXLOCK = "canceller-voxlock"
-- plugin label → the starts of graphs holding it not yet counted clean,
-- as text, the one of this run included
local starts = {}
-- The PipeWire this run talks to, by the cookie it draws as it starts. A
-- microphone's plugins run in PipeWire: their starts left by the last run
-- count only when PipeWire started again since. The canceler's, in
-- WirePlumber, always count.
local pipewire = State ("bigsound-pipewire")
local cookie = tostring (Core.get_info ().cookie)
local last_run = pipewire:load ()
local same_pipewire = last_run.cookie == cookie
-- A run in this PipeWire that saved no graph key loaded at
-- LEGACY_GRAPH_KEY, and multi-output.lua its delay at LEGACY_SLOT; a
-- converter WirePlumber did not create outlives it holding them. The state's
-- `legacy` tells multi-output.lua too, until PipeWire starts again, and every
-- run takes them out of each node when it first handles it.
local legacy_graph = same_pipewire and (last_run.graph ~= GRAPH_KEY or last_run.legacy == "true")
for label, count in pairs (canary:load ()) do
  if label == GTCRN or label == CANCELER_VOXLOCK or label == VOICE_CANARY or not same_pipewire then
    starts [label] = count
  end
end
if same_pipewire then
  canary:save (starts)
end
if not same_pipewire or last_run.graph ~= GRAPH_KEY then
  pipewire:save ({ cookie = cookie, graph = GRAPH_KEY, legacy = legacy_graph and "true" or nil })
end
-- labels whose start this run counted
local armed = {}
-- Whether this run judged VoxLock's starts (see blame_voxlock).
local voxlock_judged = false

local ECHO_CANCEL = "echo-cancel"
local CANCELER = "canceller"
-- How long what the canceler or the Clearer voice filter should be must hold still
-- before it loads, unloads or reloads: a burst of changes reloads it once.
local SETTLE_MS = 500
local MODES = { auto = true, on = true, off = true }
local canceler_section = Conf.get_section_as_json ("bigsound.echo-cancel")
if canceler_section == nil then
  log:warning ("no bigsound.echo-cancel section: no echo canceler loads")
end
-- The canceler loaded (`module`), what it was loaded or left out for
-- (`identity`), what `canceller` tells (`told`, and `written` as its
-- text), the settling timeout and the identity it settles to (`pending`),
-- and whether a start of it is counted in the canary (`armed`).
local echo = {}
-- Whether a start of VoxLock in the canceler's converter is counted in the
-- canary (`armed`).
local echo_voxlock = {}

local VOICE_FILTER = "voice-filter"
local CLEANING = "cleaning"
local voice_section = Conf.get_section_as_json ("bigsound.voice-filter")
local voice_capture = nil
if voice_section == nil then
  log:warning ("no bigsound.voice-filter section: Clearer voice cleans nothing")
else
  voice_capture = voice_section:parse ().chain ["capture.props"] ["node.name"]
end
-- As `echo`, for the Clearer voice filter's chain, and its sink (`sink`).
local voice = {}

-- What BigSound's programs wrote; nil until it is loaded.
local devices = nil
-- serial → each output, canceler reference (`reference` true) and
-- microphone: its proxy, its node id, and for an output (`output` true) or
-- a microphone (`microphone` true) its node.name, node.description, the
-- bound id of its card, its card.profile.device, its device.api, the name
-- of the Route it plays or records through and its key; for a microphone
-- its number of channels too.
local nodes = {}
-- serial → what a converter holds while it holds a graph of this script:
-- the graph's id and text, the controls sent (`params`) and the entry's
-- controls last asked for (`target`).
local held = {}
-- serial → the label of the failed plugin that keeps a node's graph out
local refused = {}
-- serial → the `fallback` word of the entry a microphone plays
local fallbacks = {}
-- graph text → the labels of its LADSPA plugins
local labels_cache = {}
-- serial → the timeout of a crossfade running on that node
local fades = {}
-- serials of the nodes not handled since they were seen
local unseen = {}
-- what `listening` holds, as its fields
local listening = {}
-- what `capturing` holds, as its text; nil while it is absent
local capturing = nil

-- The event carries it after the node is gone; the node itself may not.
local function serial (event)
  return event:get_properties () ["object.serial"]
end

local function set_props (proxy, values)
  proxy:set_params ("Props", Pod.Object {
    "Spa:Pod:Object:Param:Props", "Props",
    params = Pod.Struct (values)
  })
end

local function set_graph (proxy, value)
  set_props (proxy, { GRAPH_KEY, value })
end

-- Send the controls in `params` (name → value) to every graph in the
-- converter.
local function set_controls (proxy, params)
  local values = {}
  for name, value in pairs (params) do
    table.insert (values, name)
    table.insert (values, value)
  end
  set_props (proxy, values)
end

local function metadata (source, name)
  return source:call ("get-object-manager", "metadata"):lookup {
    Constraint { "metadata.name", "=", name },
  }
end

-- A SOFA file the person loaded is the model "sofa:<sha256>"; BigSound
-- builds its impulse responses in $XDG_DATA_HOME/bigsound/hrtf/<sha256>/.
local data_home = os.getenv ("XDG_DATA_HOME")
if data_home == nil or data_home:sub (1, 1) ~= "/" then
  data_home = (os.getenv ("HOME") or "") .. "/.local/share"
end

local function on_grid (value, grid)
  for _, point in ipairs (grid) do
    if point == value then
      return true
    end
  end
  return false
end

-- The file prefix of model `name`, or nil for a name that is no model.
local function prefix_of (name)
  local sha256 = name:match ("^sofa:(" .. string.rep ("[0-9a-f]", 64) .. ")$")
  if sha256 then
    -- Escaped for the JSON string it lands in.
    return (data_home .. "/bigsound/hrtf/" .. sha256 .. "/hrir"):gsub ('[\\"]', '\\%0')
  end
  return prefixes [name]
end

-- The graph of `id`, "<model>@<azimuth>,<elevation>" and "/<voicing>"
-- for a voicing, or nil for an id that names no model, an angle off the
-- grid or a voicing without sets. Its convolvers load the set of that
-- voicing, or nothing without one.
local function graph_of (id)
  if graphs [id] == nil then
    local place, voicing = id:match ("^(.-)/(%a+)$")
    local name, azimuth, elevation = (place or id):match ("^(.+)@(%-?%d+),(%-?%d+)$")
    local prefix = name and prefix_of (name)
    azimuth, elevation = tonumber (azimuth), tonumber (elevation)
    if prefix == nil or voicing and not VOICINGS [voicing] or not on_grid (azimuth, angles.azimuths)
        or not on_grid (elevation, angles.elevations) then
      return nil
    end
    local files = SILENT
    if voicing then
      files = string.format ("%s-az%d-el%d-%s.wav", prefix, azimuth, elevation, voicing)
    end
    graphs [id] = graph:gsub (template_files, (files:gsub ("%%", "%%%%")))
  end
  return graphs [id]
end

-- The graph `entry` names: an id of graph_of, ORIGINAL for none, or the
-- section's for no entry or one naming a model, angle or voicing unknown
-- here.
local function graph_id (entry)
  if entry == nil then
    return default_graph
  elseif entry.graph == ORIGINAL or entry.graph == LIMITER and graphs [LIMITER] then
    return entry.graph
  end
  local azimuth = math.tointeger (entry.azimuth)
  local elevation = math.tointeger (entry.elevation)
  if entry.graph == "chain" and type (entry.model) == "string" and azimuth and elevation then
    local id = entry.model .. "@" .. azimuth .. "," .. elevation
    if type (entry.voicing) == "string" then
      id = id .. "/" .. entry.voicing
    end
    if graph_of (id) then
      return id
    end
  end
  log:warning ("unknown graph, head model, angle or voicing in an entry: loading the first")
  return default_graph
end

-- `value`, a table of tables, booleans, numbers and strings, as Json; a
-- table with a first item is an array.
local function json_of (value)
  if type (value) ~= "table" then
    return value
  end
  local items = {}
  for name, item in pairs (value) do
    items [name] = json_of (item)
  end
  return value [1] ~= nil and Json.Array (items) or Json.Object (items)
end

-- `params` with each control `bounds` names held within its "max" and
-- "min".
local function held_within (params, bounds)
  for name, most in pairs (bounds.max or {}) do
    if params [name] ~= nil and params [name] > most then
      params [name] = most
    end
  end
  for name, least in pairs (bounds.min or {}) do
    if params [name] ~= nil and params [name] < least then
      params [name] = least
    end
  end
  return params
end

-- The controls of `entry`, name → finite number: the entry is text a file
-- holds, and SPA JSON reads a number past a float's range as infinite.
local function params_of (entry)
  local params = {}
  if entry and type (entry.params) == "table" then
    for name, value in pairs (entry.params) do
      if type (name) == "string" and type (value) == "number" and value == value
          and math.abs (value) ~= math.huge then
        params [name] = value
      end
    end
  end
  return params
end

local function same (a, b)
  for name, value in pairs (a) do
    if b [name] ~= value then
      return false
    end
  end
  for name in pairs (b) do
    if a [name] == nil then
      return false
    end
  end
  return true
end

-- The Route of the card that plays or records the output or microphone
-- `node`: the one on its card.profile.device, as pipewire-pulse picks the
-- active port.
local function device_of (source, node)
  return node.device and source:call ("get-object-manager", "device"):lookup {
    Constraint { "bound-id", "=", node.device, type = "gobject" },
  }
end

local function route_of (source, node)
  if node.profile_device == nil then
    return nil
  end
  local device = device_of (source, node)
  if device == nil then
    return nil
  end
  for param in device:iterate_params ("Route") do
    local route = param:parse ()
    if route.pod_type == "Object" and route.object_id == "Route"
        and route.properties.device == node.profile_device then
      return route.properties.name
    end
  end
  return nil
end

-- Read the Route `node` plays or records through, which names its key.
local function follow_route (source, node)
  node.route = route_of (source, node)
  node.key = node.route and (node.name .. "::" .. node.route) or node.name
end

-- The profile Automatic picks for `output` (see the top); nil when no
-- rule names one.
local function automatic_of (output)
  if rules == nil then
    return nil
  end
  local properties = output.proxy.properties:parse ()
  properties ["route.name"] = output.route
  local value = devices and devices:get (ANSWER .. output.name)
  local said = value and Json.Raw (value):parse ()
  if type (said) == "table" and said.recording == true then
    properties ["bigsound.answer"] = "recording"
  elseif type (said) == "table" and said.headphone == true then
    properties ["bigsound.answer"] = "headphone"
  end
  local picked = nil
  JsonUtils.match_rules (rules, properties, function (action, profile)
    if action == "profile" then
      picked = profile:parse ()
    end
    return true
  end)
  return type (picked) == "string" and picked or nil
end

-- What `output` plays: its entry while it has no `automatic` (the person
-- chose it) or Automatic still picks the profile it names, else
-- Automatic's pick as "bigsound.profiles" holds it.
local function entry_of (output)
  local automatic = automatic_of (output)
  local value = devices:get (ENTRY .. output.key)
  local entry = value and Json.Raw (value):parse ()
  if type (entry) == "table" and (entry.automatic == nil or entry.automatic == automatic) then
    return entry
  end
  return automatic and bundled [automatic]
end

-- The output or microphone (`kind`) that the default metadata's `key`
-- names; nil while it names none of them. Any client may write the key,
-- so its value may be no object.
local function default_node (source, key, kind)
  local default = metadata (source, "default")
  local value = default and default:find (0, key)
  local parsed = value and Json.Raw (value):parse ()
  local name = type (parsed) == "table" and type (parsed.name) == "string" and parsed.name or nil
  for _, node in pairs (nodes) do
    if node [kind] and node.name == name then
      return node
    end
  end
  return nil
end

-- The output that is the default sink, as default-nodes chose it; nil
-- while it is none of them.
local function default_output (source)
  return default_node (source, "default.audio.sink", "output")
end

-- The output whose entry the node `node` plays: itself, or for a canceler
-- reference the output it is linked to, else the default sink.
local function output_of (source, node)
  if node.output then
    return node
  end
  local link = source:call ("get-object-manager", "link"):lookup {
    Constraint { "link.input.node", "=", tostring (node.id), type = "pw-global" },
  }
  local peer = link and tonumber (link.properties ["link.output.node"])
  for _, output in pairs (nodes) do
    if output.output and output.id == peer then
      return output
    end
  end
  return default_output (source)
end

local function stop_fade (key)
  if fades [key] then
    fades [key]:destroy ()
    fades [key] = nil
  end
end

-- Send the controls of `params` that the graph `key` holds otherwise:
-- the HRTF mixers' gains in steps (see CROSSFADE), after the others.
local function change (key, params)
  local proxy, now = nodes [key].proxy, held [key]
  if same (params, now.target) then
    return
  end
  now.target = params
  stop_fade (key)
  local at_once, fading, largest = {}, {}, 0
  for name, value in pairs (params) do
    local from = now.params [name]
    if from ~= nil and from ~= value and name:find (CROSSFADE.controls) then
      fading [name] = { from = from, to = value }
      largest = math.max (largest, math.abs (value - from))
    elseif from ~= value then
      at_once [name] = value
      now.params [name] = value
    end
  end
  if next (at_once) then
    set_controls (proxy, at_once)
  end
  local steps = math.min (CROSSFADE.steps, math.ceil (largest * CROSSFADE.steps))
  local step = 0
  local function advance ()
    step = step + 1
    local values = {}
    for name, fade in pairs (fading) do
      values [name] = step == steps and fade.to or fade.from + (fade.to - fade.from) * step / steps
      now.params [name] = values [name]
    end
    set_controls (proxy, values)
    if step < steps then
      return true
    end
    fades [key] = nil
    return false
  end
  if next (fading) then
    advance ()
    if step < steps then
      fades [key] = Core.timeout_add (CROSSFADE.interval, advance)
    end
  end
end

-- The labels of the LADSPA plugins in graph `text`. A plugin run on a worker
-- thread, `<label>_deferred`, goes by its plain label, which its fault file
-- holds.
local function labels_of (text)
  if labels_cache [text] == nil then
    local labels = {}
    for _, node in ipairs (Json.Raw (text):parse ().nodes or {}) do
      if node.type == "ladspa" and type (node.label) == "string" then
        table.insert (labels, (node.label:gsub ("_deferred$", "")))
      end
    end
    labels_cache [text] = labels
  end
  return labels_cache [text]
end

-- The label of a plugin in graph `text` marked failed; nil for none.
local function fault_in (text)
  for _, label in ipairs (labels_of (text)) do
    if devices:get (FAULT .. label) ~= nil then
      return label
    end
  end
  return nil
end

local function save_canary ()
  local saved, e = canary:save (starts)
  if not saved then
    log:warning ("bigsound-canary not saved: " .. e)
  end
end

-- Mark VoxLock failed when its last two starts, in a microphone's
-- converter or in the canceler's, did not run cleanly (see the top), once
-- a run and before any graph loads, so neither a graph without it that
-- holds the denoiser it follows nor GTCRN is blamed in its place. It goes
-- first: the optional plugin, and the heaviest, whose crash most likely
-- means a processor short of what it needs, where the denoiser runs on
-- every microphone. The crashes are blamed on it alone, so every start
-- they counted goes with its mark.
local function blame_voxlock ()
  if voxlock_judged then
    return
  end
  voxlock_judged = true
  if (tonumber (starts [VOXLOCK]) or 0) < 2 and (tonumber (starts [CANCELER_VOXLOCK]) or 0) < 2 then
    return
  end
  log:warning ("plugin " .. VOXLOCK .. " stopped twice before running cleanly: marked failed")
  devices:set (FAULT .. VOXLOCK, "1")
  starts = {}
  save_canary ()
end

-- Mark failed the first plugin of `labels` whose last two starts did not
-- run cleanly (see the top), unless this run counted one; its label. The
-- crashes are blamed on that plugin alone, so the starts they counted for
-- the graph's other plugins go with its mark.
local function canary_fault (labels)
  for _, label in ipairs (labels) do
    if not armed [label] and (tonumber (starts [label]) or 0) >= 2 then
      log:warning ("plugin " .. label .. " stopped twice before running cleanly: marked failed")
      devices:set (FAULT .. label, "1")
      for _, other in ipairs (labels) do
        starts [other] = nil
      end
      save_canary ()
      return label
    end
  end
  return nil
end

-- Count a start of each of `labels` not counted in this run, and take it
-- back once it has run for CANARY_MS.
local function arm (labels)
  for _, label in ipairs (labels) do
    if not armed [label] then
      armed [label] = true
      starts [label] = tostring ((tonumber (starts [label]) or 0) + 1)
      save_canary ()
      Core.timeout_add (CANARY_MS, function ()
        starts [label] = nil
        save_canary ()
        return false
      end)
    end
  end
end

-- Count a start of `hosted`, a module WirePlumber hosts, as `key` in the
-- canary until it has run for CANARY_MS: a crash in it takes WirePlumber
-- down and leaves no file.
local function arm_hosted (hosted, key)
  if hosted.armed then
    return
  end
  hosted.armed = true
  hosted.attempt = (hosted.attempt or 0) + 1
  local attempt = hosted.attempt
  starts [key] = tostring ((tonumber (starts [key]) or 0) + 1)
  save_canary ()
  Core.timeout_add (CANARY_MS, function ()
    if hosted.attempt == attempt then
      hosted.armed = false
      starts [key] = nil
      save_canary ()
    end
    return false
  end)
end

-- Take back the start `arm_hosted` counted for `hosted`, as `key`, when the
-- module never loaded: a refused load is no crash, and two of them would mark
-- it failed. The next attempt arms afresh, and this one's timer does nothing.
local function disarm_refused (hosted, key)
  hosted.armed = false
  hosted.attempt = hosted.attempt + 1
  local count = (tonumber (starts [key]) or 1) - 1
  starts [key] = count > 0 and tostring (count) or nil
  save_canary ()
end

-- Count a start of VoxLock with the canceler's while the canceler's
-- converter, node `key`, holds a graph of it: a crash there takes
-- WirePlumber down as one in GTCRN does, and is VoxLock's to answer for
-- (see blame_voxlock).
local function arm_canceler_voxlock (key)
  if not echo.armed or held [key] == nil then
    return
  end
  for _, label in ipairs (labels_of (held [key].text)) do
    if label == VOXLOCK then
      arm_hosted (echo_voxlock, CANCELER_VOXLOCK)
    end
  end
end

-- Bring the converter of node `key` to hold graph `id`, whose text is
-- `text`, with the controls `params`; no graph for a nil `id`. A node not
-- handled since it was seen loses any graph left in its converter.
local function hold (key, id, text, params)
  local node = nodes [key]
  if unseen [key] then
    unseen [key] = nil
    if legacy_graph then
      log:info (node.proxy, "taking out a graph left at " .. LEGACY_GRAPH_KEY)
      set_props (node.proxy, { LEGACY_GRAPH_KEY, Pod.None () })
    end
    if id == nil then
      log:info (node.proxy, "taking out any graph left in the converter")
      set_graph (node.proxy, Pod.None ())
    end
  end
  if id == nil then
    if held [key] then
      log:info (node.proxy, "unloading the BigSound graph")
      stop_fade (key)
      set_graph (node.proxy, Pod.None ())
      held [key] = nil
    end
  elseif held [key] == nil or held [key].graph ~= id then
    log:info (node.proxy, "loading the BigSound graph '" .. id .. "'")
    stop_fade (key)
    set_graph (node.proxy, text)
    if next (params) then
      set_controls (node.proxy, params)
    end
    local sent = {}
    for name, value in pairs (params) do
      sent [name] = value
    end
    held [key] = { graph = id, text = text, params = sent, target = params }
  else
    change (key, params)
  end
end

-- Bring the converter of output or reference `key` in line with its entry
-- while processing is `on`.
local function apply (source, key, on)
  local entry = nil
  local bounds = {}
  if on then
    local output = output_of (source, nodes [key])
    entry = output and entry_of (output)
    bounds = output and caps [output.api] or {}
  end
  local id = on and graph_id (entry) or nil
  local fault = nil
  if id and id ~= ORIGINAL then
    fault = fault_in (graphs [id])
    id = fault and ORIGINAL or id
  end
  if id == ORIGINAL then
    local original = graphs [bounds.original]
    local original_fault = original and fault_in (original)
    fault = fault or original_fault
    id = original and not original_fault and bounds.original or nil
  end
  refused [key] = fault
  hold (key, id, id and graphs [id], held_within (params_of (entry), bounds))
end

-- The graph of the last rule of "bigsound.capture-rules" that matches
-- microphone `mic`; nil when none does.
local function ruled_graph (mic)
  if capture_rules == nil then
    return nil
  end
  local properties = mic.proxy.properties:parse ()
  properties ["route.name"] = mic.route
  local picked = nil
  JsonUtils.match_rules (capture_rules, properties, function (action, graph)
    if action == "graph" then
      picked = graph:parse ()
    end
    return true
  end)
  return type (picked) == "string" and picked or nil
end

-- Entry `key` of the devices' mirror as a table; nil for none, or for one
-- that is no object.
local function capture_entry (key)
  local value = devices:get (key)
  local entry = value and Json.Raw (value):parse ()
  return type (entry) == "table" and entry or nil
end

-- What microphone `mic` plays (see the top) on a node of `channels`: its
-- entry, and the model of its voice graph with the graph's text, or nil for
-- none.
local function capture_of (mic, channels)
  local own = capture_entry (CAPTURE .. mic.key)
  local every = capture_entry (EVERY_MICROPHONE)
  local entry = own or every
  local graph = own and own.graph or ruled_graph (mic) or every and every.graph or VOICE
  if graph == ORIGINAL then
    return entry, nil
  elseif graph ~= VOICE then
    log:warning (mic.proxy, "unknown graph in a microphone's entry: loading the voice graph")
  end
  local model = entry and entry.model
  if capture.models [model] == nil then
    if model ~= nil then
      log:warning (mic.proxy, "unknown model in a microphone's entry: loading the default")
    end
    model = capture.default
  end
  local shape = SHAPES [channels]
  local text = capture.models [model] and shape and capture.models [model] [shape]
  return entry, text and model, text
end

-- The serial of the canceler whose smart filter takes the recorders of
-- microphone `mic`; nil for none.
local function canceler_of (mic)
  for serial, node in pairs (nodes) do
    if node.canceller and node.target == mic.name then
      return serial
    end
  end
  return nil
end

-- The serial of the node that holds microphone `key`'s graph: its
-- canceler's, else its own.
local function holder_of (key)
  return canceler_of (nodes [key]) or key
end

-- Bring the graph of microphone `key` in line with its entry while the
-- microphone's switch is on, in the converter of its canceler while one
-- takes its recorders; while it is off, take out only a graph this script
-- loaded.
local function apply_microphone (key)
  refused [key] = nil
  fallbacks [key] = nil
  local on = devices:get (SWITCH) == "1"
  local holder = on and holder_of (key) or key
  if held [key] and (not on or holder ~= key) then
    hold (key, nil)
  end
  if not on then
    return
  end
  local entry, model, text = capture_of (nodes [key], nodes [holder].channels)
  if text then
    refused [key] = fault_in (text) or canary_fault (labels_of (text))
  end
  if refused [key] then
    model, text = nil, nil
  end
  -- The entry is text a file holds: only a short word is taken from it.
  local word = text and entry and entry.fallback
  if type (word) == "string" and #word <= 64 then
    fallbacks [key] = word
  end
  local params = params_of (entry)
  if holder ~= key and entry then
    for name, value in pairs (params_of ({ params = entry.canceller })) do
      params [name] = value
    end
  end
  hold (holder, model, text, params)
  -- A crash in the canceler's converter takes WirePlumber down, which
  -- the canceler's own count stands for, with VoxLock's beside it.
  if holder ~= key then
    arm_canceler_voxlock (holder)
  elseif held [key] and nodes [key].proxy:get_state () ~= "suspended" then
    arm (labels_of (text))
  end
end

-- Take out the graph of a canceler whose microphone is gone, or while the
-- microphones' switch is off.
local function release_cancelers ()
  local on = devices:get (SWITCH) == "1"
  for key, node in pairs (nodes) do
    if node.canceller and held [key] then
      local claimed = false
      for _, mic in pairs (nodes) do
        claimed = claimed or (on and mic.microphone and mic.name == node.target)
      end
      if not claimed then
        hold (key, nil)
      end
    end
  end
end

-- Write `listening` when what it says changed, and the caps of the
-- outputs while the metadata does not hold them.
local function publish_listening (source)
  local meta = metadata (source, METADATA)
  if meta == nil then
    return
  end
  if meta:find (0, CAPS) == nil then
    meta:set (0, CAPS, "Spa:String:JSON", json_of (caps):to_string ())
  end
  local wanted = {}
  local output = default_output (source)
  if output then
    local graph = "off"
    local key = nil
    if devices and devices:get ("enabled") == "true" then
      for serial, node in pairs (nodes) do
        if node == output then
          key = serial
        end
      end
      graph = held [key] and held [key].graph or ORIGINAL
    end
    wanted = { key = output.key, description = output.description, graph = graph,
               automatic = automatic_of (output), fault = key and refused [key] }
  end
  if wanted.key == listening.key and wanted.description == listening.description
      and wanted.graph == listening.graph and wanted.automatic == listening.automatic
      and wanted.fault == listening.fault then
    return
  end
  listening = wanted
  if wanted.key == nil then
    meta:set (0, "listening", nil, nil)
  else
    meta:set (0, "listening", "Spa:String:JSON", Json.Object (wanted):to_string ())
  end
end

-- Write `capturing` when what it says changed.
local function publish_capturing (source)
  local meta = metadata (source, METADATA)
  if meta == nil then
    return
  end
  local wanted = nil
  if devices and devices:get (SWITCH) == "1" then
    local microphones = {}
    for serial, node in pairs (nodes) do
      if node.microphone then
        local holder = holder_of (serial)
        local now = held [holder]
        microphones [node.key] = now and { graph = VOICE, model = now.graph,
                                           canceller = holder ~= serial or nil,
                                           fallback = fallbacks [serial] }
            or { graph = ORIGINAL, fault = refused [serial] }
      end
    end
    wanted = json_of (microphones):to_string ()
  end
  if wanted ~= capturing then
    capturing = wanted
    meta:set (0, CAPTURING, wanted and "Spa:String:JSON", wanted)
  end
end

-- The output that plays to the speakers or headphones, as
-- echo-cancel-routing.lua takes the canceler's reference from it: the
-- configured default sink, else the default sink, else the output of the
-- highest priority; nil while there is no output.
local function physical_output (source)
  local output = default_node (source, "default.configured.audio.sink", "output")
      or default_node (source, "default.audio.sink", "output")
  if output then
    return output
  end
  local best = -math.huge
  for _, node in pairs (nodes) do
    if node.output then
      local properties = node.proxy.properties
      local priority = tonumber (properties ["priority.session"])
          or tonumber (properties ["priority.driver"]) or node.id
      if priority > best then
        output, best = node, priority
      end
    end
  end
  return output
end

-- Whether the microphone cannot hear `output`: its device's or its own
-- form factor, or the Route it plays through, names headphones or a
-- headset. A line-out or HDMI port is heard, as is an output whose port
-- cannot tell (a built-in line-out jack detects nothing).
local function private (source, output)
  local device = device_of (source, output)
  for _, text in ipairs {
    device and device.properties ["device.form-factor"] or "",
    output.proxy.properties ["device.form-factor"] or "",
    output.route or "",
  } do
    text = text:lower ()
    if text:find ("headphone", 1, true) or text:find ("headset", 1, true) then
      return true
    end
  end
  return false
end

-- What the canceler should be: `args` to load it with, or none and
-- `reason` (and `fault`) why not, as `canceller` tells it (see the top).
-- Mode and switches come from the mirror, text a file holds, so only
-- the words and booleans the args take are read from them.
local function canceler_plan (source)
  local request = capture_entry (ECHO_CANCEL)
  local mode = request and MODES [request.mode] and request.mode or "off"
  if mode == "off" then
    return { reason = "off" }
  end
  local output = physical_output (source)
  if mode == "auto" and output and private (source, output) then
    return { reason = "headphones" }
  end
  if devices:get (FAULT .. GTCRN) ~= nil then
    return { reason = "fault", fault = GTCRN }
  end
  local microphone = default_node (source, "default.configured.audio.source", "microphone")
      or default_node (source, "default.audio.source", "microphone")
  if microphone == nil or canceler_section == nil then
    return { reason = "no-microphone" }
  end
  local args = canceler_section:parse ()
  args ["source.props"] ["filter.smart.target"] = { ["node.name"] = microphone.name }
  local gtcrn = args ["aec.args"]
  gtcrn ["gtcrn.track-delay"] = request.track_delay == true
  -- Tracking runs on the worker.
  gtcrn ["gtcrn.async-delay"] = request.async_delay == true or request.track_delay == true
  gtcrn ["gtcrn.hb-adaptation-guard"] = request.hb_guard == true
  gtcrn ["gtcrn.reference-silence-bypass"] = request.reference_bypass == true
  local reason = mode == "on" and "on" or "speakers"
  -- The reference path is part of what it is loaded for: another output
  -- or Route reloads it, to estimate the delay of the new path again.
  local identity = { reason, microphone.name, output and output.key or "" }
  for _, switch in ipairs { "gtcrn.track-delay", "gtcrn.async-delay", "gtcrn.hb-adaptation-guard",
      "gtcrn.reference-silence-bypass" } do
    table.insert (identity, tostring (gtcrn [switch]))
  end
  return { reason = reason, args = json_of (args):to_string (), identity = table.concat (identity, "\n") }
end

local function identity_of (plan)
  return plan.identity or plan.reason
end

-- Write what `hosted`, the canceler or the Clearer voice filter, tells in `key`
-- when it changed.
local function publish_told (source, hosted, key)
  local meta = metadata (source, METADATA)
  if meta == nil or hosted.told == nil then
    return
  end
  local text = Json.Object (hosted.told):to_string ()
  if text ~= hosted.written then
    hosted.written = text
    meta:set (0, key, "Spa:String:JSON", text)
  end
end

-- Bring the canceler in line with `plan`: unload it, then load it with
-- the plan's args, unless its last two starts did not run cleanly, which
-- marks GTCRN failed instead.
local function settle_canceler (source, plan)
  if echo.module then
    log:info ("unloading the echo canceler")
    echo.module:unload ()
    echo.module = nil
  end
  if plan.args and not echo.armed and (tonumber (starts [GTCRN]) or 0) >= 2 then
    log:warning ("echo canceler " .. GTCRN .. " stopped twice before running cleanly: marked failed")
    devices:set (FAULT .. GTCRN, "1")
    starts [GTCRN] = nil
    save_canary ()
    plan = { reason = "fault", fault = GTCRN }
  end
  if plan.args then
    log:info ("loading the echo canceler (" .. plan.reason .. ")")
    -- Blamed on GTCRN, whatever microphone graph its converter holds but
    -- VoxLock (see arm_canceler_voxlock).
    arm_hosted (echo, GTCRN)
    echo.module = LocalModule ("libpipewire-module-echo-cancel", plan.args, {})
    if echo.module == nil then
      log:warning ("libpipewire-module-echo-cancel did not load")
      disarm_refused (echo, GTCRN)
      plan = { reason = "failed" }
    end
  end
  echo.identity = identity_of (plan)
  echo.told = { loaded = echo.module ~= nil, reason = plan.reason, fault = plan.fault }
  publish_told (source, echo, CANCELER)
end

-- Settle `hosted`, the canceler or the Clearer voice filter, with `settle` once
-- what `plan_of` makes of it has held still for SETTLE_MS.
local function follow (source, hosted, plan_of, settle)
  local identity = identity_of (plan_of (source))
  if hosted.timer then
    if identity == hosted.pending then
      return
    end
    hosted.timer:destroy ()
    hosted.timer = nil
  end
  if identity == hosted.identity then
    return
  end
  hosted.pending = identity
  hosted.timer = Core.timeout_add (SETTLE_MS, function ()
    hosted.timer = nil
    local now = Plugin.find ("standard-event-source")
    settle (now, plan_of (now))
    return false
  end)
end

-- Whether Clearer voice sends a stream through the filter: a `voice.program.` entry
-- of "bigsound-devices" or a `voice.stream.` entry of "bigsound" is "1".
local function voice_chosen (source)
  for name, prefix in pairs { ["bigsound-devices"] = "voice.program.", [METADATA] = "voice.stream." } do
    local meta = metadata (source, name)
    if meta then
      for _, key, _, value in meta:iterate (0) do
        if value == "1" and key:sub (1, #prefix) == prefix then
          return true
        end
      end
    end
  end
  return false
end

-- What the Clearer voice filter should be: the sink's properties (`sink`) and the
-- chain's `args` to load it with, or none and `reason` (and `fault`) why
-- not, as `cleaning` tells it (see the top). The entry is text a file
-- holds: only a model and channel mode the graphs have, controls the graph
-- has (as params_of takes them), and a short description are taken from it.
local function voice_plan (source)
  local request = capture_entry (VOICE_FILTER)
  if not voice_chosen (source) then
    return { reason = "none" }
  elseif request == nil or voice_section == nil then
    -- `bigsound sync` renders the entry at each WirePlumber start.
    return { reason = "failed" }
  end
  local model = capture.models [request.model] and request.model or capture.default
  local shape = request.channels == "stereo" and "mono" or "stereo"
  local text = capture.models [model] and capture.models [model] [shape]
  if text == nil then
    return { reason = "failed" }
  end
  local fault = fault_in (text)
  if fault then
    return { reason = "fault", fault = fault }
  end
  local graph = Json.Raw (text):parse ()
  local params = params_of (request)
  local identity = {}
  for _, node in ipairs (graph.nodes) do
    for control in pairs (node.control or {}) do
      local value = params [node.name .. ":" .. control]
      if value then
        node.control [control] = value
        table.insert (identity, node.name .. ":" .. control .. "=" .. value)
      end
    end
  end
  table.sort (identity)
  table.insert (identity, 1, model .. "/" .. shape)
  local args = voice_section:parse ()
  args.chain ["filter.graph"] = graph
  local description = request.description
  if type (description) == "string" and #description > 0 and #description <= 128 then
    args.sink ["node.description"] = description
  end
  return { reason = "chosen", sink = args.sink, args = json_of (args.chain):to_string (),
           labels = labels_of (text), identity = table.concat (identity, "\n") }
end

-- Bring the Clearer voice filter in line with `plan`: unload its chain, then load it
-- with the plan's args behind its sink, made if it is not there, unless
-- its last two starts did not run cleanly, which marks its noise model
-- failed instead. A filter not loaded takes its sink with it.
local function settle_voice (source, plan)
  if voice.module then
    log:info ("unloading the Clearer voice filter's chain")
    voice.module:unload ()
    voice.module = nil
  end
  if plan.args and not voice.armed and (tonumber (starts [VOICE_CANARY]) or 0) >= 2 then
    local label = plan.labels [1]
    log:warning ("Clearer voice filter " .. label .. " stopped twice before running cleanly: marked failed")
    devices:set (FAULT .. label, "1")
    starts [VOICE_CANARY] = nil
    save_canary ()
    plan = { reason = "fault", fault = label }
  end
  if plan.args then
    if voice.sink == nil then
      log:info ("making the Clearer voice filter's sink")
      voice.sink = Node ("adapter", plan.sink)
      voice.sink:activate (Feature.Proxy.BOUND)
    end
    log:info ("loading the Clearer voice filter's chain")
    arm_hosted (voice, VOICE_CANARY)
    voice.module = LocalModule ("libpipewire-module-filter-chain", plan.args, {})
    if voice.module == nil then
      log:warning ("libpipewire-module-filter-chain did not load")
      disarm_refused (voice, VOICE_CANARY)
      plan = { reason = "failed" }
    end
  end
  if voice.module == nil and voice.sink then
    log:info ("removing the Clearer voice filter's sink")
    voice.sink:request_destroy ()
    voice.sink = nil
  end
  voice.identity = identity_of (plan)
  voice.told = { loaded = voice.module ~= nil, reason = plan.reason, fault = plan.fault }
  publish_told (source, voice, CLEANING)
end

local function sync (source)
  if devices ~= nil then
    blame_voxlock ()
    local on = devices:get ("enabled") == "true"
    for key, node in pairs (nodes) do
      if node.microphone then
        apply_microphone (key)
      elseif not node.canceller then
        apply (source, key, on)
      end
    end
    release_cancelers ()
    follow (source, echo, canceler_plan, settle_canceler)
    follow (source, voice, voice_plan, settle_voice)
  end
  publish_listening (source)
  publish_capturing (source)
  publish_told (source, echo, CANCELER)
  publish_told (source, voice, CLEANING)
end

local state = StateMetadata ("bigsound-devices")
state:activate (Features.ALL, function (_, e)
  if e then
    log:warning ("bigsound-devices not loaded, BigSound processes nothing: " .. tostring (e))
    return
  end
  devices = state
  -- Nodes are seen through the event source: none means it may not have
  -- started yet, and the nodes it reports then are handled as they come.
  if next (nodes) ~= nil then
    sync (Plugin.find ("standard-event-source"))
  end
end)

local function changed (name, interests, execute)
  SimpleEventHook {
    name = "bigsound/" .. name,
    interests = interests,
    execute = execute or function (event)
      sync (event:get_source ())
    end
  }:register ()
end

changed ("devices-changed", {
  EventInterest {
    Constraint { "event.type", "=", "metadata-changed" },
    Constraint { "metadata.name", "=", "bigsound-devices" },
  },
})

-- The default sink plays its graph; the canceler follows the default
-- sink and microphone, chosen or in use.
changed ("default-changed", {
  EventInterest {
    Constraint { "event.type", "=", "metadata-changed" },
    Constraint { "metadata.name", "=", "default" },
    Constraint { "event.subject.key", "c", "default.audio.sink", "default.configured.audio.sink",
        "default.audio.source", "default.configured.audio.source" },
  },
})

-- A stream chosen or refused in the window sends it through the Clearer voice filter
-- or not.
changed ("stream-chosen", {
  EventInterest {
    Constraint { "event.type", "=", "metadata-changed" },
    Constraint { "metadata.name", "=", METADATA },
    Constraint { "event.subject.key", "#", "voice.stream.*" },
  },
}, function (event)
  if devices ~= nil then
    follow (event:get_source (), voice, voice_plan, settle_voice)
  end
end)

-- A link into a canceler reference picks the output whose entry it plays.
changed ("reference-linked", {
  EventInterest {
    Constraint { "event.type", "c", "link-added", "link-removed" },
  },
}, function (event)
  local input = tonumber (event:get_properties () ["link.input.node"])
  for _, node in pairs (nodes) do
    if node.reference and node.id == input then
      sync (event:get_source ())
      return
    end
  end
end)

-- A Route switched on a card: a jack plugged in, or the person picking
-- another port, gives the output or microphone on it another key.
changed ("route-changed", {
  EventInterest {
    Constraint { "event.type", "=", "device-params-changed" },
    Constraint { "event.subject.param-id", "=", "Route" },
  },
}, function (event)
  local source = event:get_source ()
  local device = tostring (event:get_subject () ["bound-id"])
  for _, node in pairs (nodes) do
    if node.device == device then
      follow_route (source, node)
    end
  end
  sync (source)
end)

-- device.api is set by the ALSA and BlueZ device plugins; virtual sinks
-- (filters, loopbacks, network and pipe sinks) have none.
local function output (event_type)
  return EventInterest {
    Constraint { "event.type", "=", event_type },
    Constraint { "media.class", "=", "Audio/Sink" },
    Constraint { "device.api", "c", "alsa", "bluez5" },
  }
end

-- The reference stream of libpipewire-module-echo-cancel in monitor mode,
-- as the canceler of this script and PipeWire's own module name it.
local function reference (event_type)
  return EventInterest {
    Constraint { "event.type", "=", event_type },
    Constraint { "node.name", "=", "echo-cancel-sink" },
    Constraint { "media.class", "=", "Stream/Input/Audio" },
    Constraint { "stream.capture.sink", "=", "true" },
    Constraint { "node.link-group", "#", "echo-cancel-*" },
  }
end

-- An ALSA microphone; the data loop of 60-bigsound-capture-loop.conf
-- takes the same ones.
local function microphone (event_type)
  return EventInterest {
    Constraint { "event.type", "=", event_type },
    Constraint { "media.class", "=", "Audio/Source" },
    Constraint { "device.api", "=", "alsa" },
  }
end

-- An echo canceler made the smart filter of the microphone it captures.
local function canceler (event_type)
  return EventInterest {
    Constraint { "event.type", "=", event_type },
    Constraint { "media.class", "=", "Audio/Source" },
    Constraint { "node.link-group", "#", "echo-cancel-*" },
    Constraint { "filter.smart.target", "+" },
  }
end

changed ("node-added", { output ("node-added"), reference ("node-added"), microphone ("node-added"),
    canceler ("node-added") },
    function (event)
  local key = serial (event)
  local properties = event:get_properties ()
  local proxy = event:get_subject ()
  local node = { proxy = proxy, id = proxy ["bound-id"] }
  local class = properties ["media.class"]
  if properties ["filter.smart.target"] ~= nil and properties ["device.api"] == nil then
    node.canceller = true
    local target = Json.Raw (properties ["filter.smart.target"]):parse ()
    node.target = type (target) == "table" and target ["node.name"] or nil
    -- The canceler is mono.
    node.channels = tonumber (properties ["audio.channels"]) or 1
  elseif class == "Audio/Sink" or class == "Audio/Source" then
    node.output = class == "Audio/Sink"
    node.microphone = class == "Audio/Source"
    node.name = properties ["node.name"]
    node.description = properties ["node.description"] or node.name
    node.api = properties ["device.api"]
    node.device = properties ["device.id"]
    node.profile_device = tonumber (properties ["card.profile.device"])
    -- ALSA's nodes name both; audio.position is "[ FL FR ]" or "FL,FR".
    local _, positions = (properties ["audio.position"] or ""):gsub ("%w+", "")
    node.channels = tonumber (properties ["audio.channels"]) or positions
    follow_route (event:get_source (), node)
  else
    node.reference = true
  end
  nodes [key] = node
  unseen [key] = true
  sync (event:get_source ())
end)

changed ("node-removed", { output ("node-removed"), reference ("node-removed"), microphone ("node-removed"),
    canceler ("node-removed") },
    function (event)
  local key = serial (event)
  stop_fade (key)
  nodes [key] = nil
  unseen [key] = nil
  held [key] = nil
  refused [key] = nil
  fallbacks [key] = nil
  sync (event:get_source ())
end)

-- A microphone that leaves "suspended" starts its plugins (see the top).
-- A graph sent before its node had a format starts with it, but the
-- controls sent with it are lost and Props keeps none: they go again as
-- the node leaves "suspended".
changed ("node-started", { output ("node-state-changed"), reference ("node-state-changed"),
    microphone ("node-state-changed"), canceler ("node-state-changed") },
    function (event)
  local properties = event:get_properties ()
  local key = serial (event)
  local node = nodes [key]
  if node == nil or properties ["event.subject.new-state"] == "suspended" then
    return
  elseif node.canceller then
    arm_hosted (echo, GTCRN)
    arm_canceler_voxlock (key)
  elseif node.microphone then
    if held [key] then
      arm (labels_of (held [key].text))
    end
  elseif properties ["event.subject.old-state"] ~= "suspended" then
    return
  end
  if held [key] and next (held [key].params) then
    set_controls (node.proxy, held [key].params)
  end
end)

-- The Clearer voice filter's chain starts its plugins as its capture leaves
-- "suspended" (see the top).
if voice_capture then
  changed ("voice-filter-started", {
    EventInterest {
      Constraint { "event.type", "=", "node-state-changed" },
      Constraint { "node.name", "=", voice_capture },
    },
  }, function (event)
    if voice.module and event:get_properties () ["event.subject.new-state"] ~= "suspended" then
      arm_hosted (voice, VOICE_CANARY)
    end
  end)
end
