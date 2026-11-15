-- BigSound
--
-- Loads BigSound's filter graph (the "bigsound.filter-graph" section of
-- 80-bigsound.conf) into the converter of every ALSA and Bluetooth output
-- while a node named "bigsound-processing" exists, and unloads it when the
-- last such node goes. The BigSound daemon creates that node to turn
-- processing on and destroys it to turn processing off.
--
-- An echo canceller's reference stream gets the graph as well: it captures
-- the output's monitor, which carries the sound before the output's graph,
-- so without it the canceller subtracts an echo the speakers never played.
--
-- Each graph holds the impulse responses of one head model (the
-- "bigsound.hrtf-models" section, or a SOFA file the person loaded) at one
-- speaker angle of the "bigsound.hrtf-angles" section. The daemon names
-- them for a node in the "bigsound" metadata (subject 0), as the model's
-- name, "@", the azimuth and the elevation ("KEMAR@30,15"), and this
-- script answers once the graph holding them is loaded:
--
--   hrtf.model.<object.serial>  = <id>   written by the daemon; absent
--                                        for the graph of the section
--   hrtf.loaded.<object.serial> = <id>   written here
--
-- A graph loaded again starts from the controls of the section, which the
-- daemon sets once it sees the answer.
--
-- Two ids name no head model. "original" (Som original) leaves the
-- converter without a graph, so the node plays its sound as it comes;
-- "limiter" loads the "bigsound.limiter-graph" section, BigLoud alone,
-- which a Bluetooth output in Som original keeps for its codecs.
--
-- Everything is tracked by object.serial, which PipeWire never reuses; a
-- removed node no longer knows its id. node.filter-graph.rules is not used:
-- WirePlumber 0.5.18 keys its rule state by proxy address and keeps it after
-- the node is removed, so a device that comes back at a reused address is
-- taken for one already handled and gets no graph.

log = Log.open_topic ("s-bigsound")

-- An order of its own, so the graphs of node.filter-graph.rules, numbered
-- from 0, never replace it.
local GRAPH_KEY = "audioconvert.filter-graph.100"
local PROCESSING_NODE = "bigsound-processing"
local METADATA = "bigsound"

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
local default_graph = string.format ("%s@%d,%d", models [1].name,
    angles.azimuth, angles.elevation)
-- The files of the section's graph, as a Lua pattern: the first model's
-- prefix as plain text, every punctuation character escaped, then the
-- angle.
local template_files = models [1].hrir:gsub ("%p", "%%%0") .. "%-az%-?%d+%-el%-?%d+"
-- id → graph, filled as graphs are asked for.
local graphs = { [default_graph] = graph }

-- The ids of Som original: no graph at all, or the limiter alone.
local ORIGINAL = "original"
local limiter = Conf.get_section_as_json ("bigsound.limiter-graph")
if limiter then
  graphs ["limiter"] = limiter:to_string ()
else
  log:warning ("no bigsound.limiter-graph section: Bluetooth outputs in Som original get the whole graph")
end

-- serials of the nodes named PROCESSING_NODE
local switches = {}
-- serial → node of each output and canceller reference
local nodes = {}
-- serial → id of the impulse responses of the graph each node holds
local loaded = {}

-- The event carries it after the node is gone; the node itself may not.
local function serial (event)
  return event:get_properties () ["object.serial"]
end

local function set_graph (node, value)
  node:set_params ("Props", Pod.Object {
    "Spa:Pod:Object:Param:Props", "Props",
    params = Pod.Struct { GRAPH_KEY, value }
  })
end

local function metadata (source)
  return source:call ("get-object-manager", "metadata"):lookup {
    Constraint { "metadata.name", "=", METADATA },
  }
end

-- A SOFA file the person loaded is the model "sofa:<sha256>"; the daemon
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

-- The graph of `id`, or nil for an id that names no model or an angle off
-- the grid.
local function graph_of (id)
  if graphs [id] == nil then
    local name, azimuth, elevation = id:match ("^(.+)@(%-?%d+),(%-?%d+)$")
    local prefix = name and prefix_of (name)
    azimuth, elevation = tonumber (azimuth), tonumber (elevation)
    if prefix == nil or not on_grid (azimuth, angles.azimuths)
        or not on_grid (elevation, angles.elevations) then
      return nil
    end
    local files = string.format ("%s-az%d-el%d", prefix, azimuth, elevation)
    graphs [id] = graph:gsub (template_files, (files:gsub ("%%", "%%%%")))
  end
  return graphs [id]
end

-- The graph the daemon names for node `key`, else the section's.
local function graph_id_of (meta, key)
  local id = meta and meta:find (0, "hrtf.model." .. key)
  if id == nil or id == ORIGINAL or graph_of (id) then
    return id or default_graph
  end
  log:warning ("unknown head model or angle '" .. id .. "': loading the first")
  return default_graph
end

local function sync (source)
  local on = next (switches) ~= nil
  local meta = metadata (source)
  for key, node in pairs (nodes) do
    local id = graph_id_of (meta, key)
    if on and loaded [key] ~= id then
      if id ~= ORIGINAL then
        log:info (node, "loading the BigSound graph '" .. id .. "'")
        set_graph (node, graphs [id])
      elseif loaded [key] then
        log:info (node, "Som original: unloading the BigSound graph")
        set_graph (node, Pod.None ())
      end
      loaded [key] = id
      if meta then
        meta:set (0, "hrtf.loaded." .. key, "Spa:String", id)
      end
    elseif not on and loaded [key] then
      if loaded [key] ~= ORIGINAL then
        log:info (node, "unloading the BigSound graph")
        set_graph (node, Pod.None ())
      end
      loaded [key] = nil
      if meta then
        meta:set (0, "hrtf.loaded." .. key, nil, nil)
      end
    end
  end
end

SimpleEventHook {
  name = "bigsound/switch",
  interests = {
    EventInterest {
      Constraint { "event.type", "c", "node-added", "node-removed" },
      Constraint { "node.name", "=", PROCESSING_NODE },
    },
  },
  execute = function (event)
    local added = event:get_properties () ["event.type"] == "node-added"
    switches [serial (event)] = added or nil
    sync (event:get_source ())
  end
}:register ()

SimpleEventHook {
  name = "bigsound/head-model-changed",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "metadata-changed" },
      Constraint { "metadata.name", "=", METADATA },
      Constraint { "event.subject.key", "#", "hrtf.model.*" },
    },
  },
  execute = function (event)
    sync (event:get_source ())
  end
}:register ()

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
-- as the BigLinux microphone loader and PipeWire's own module name it.
local function reference (event_type)
  return EventInterest {
    Constraint { "event.type", "=", event_type },
    Constraint { "node.name", "=", "echo-cancel-sink" },
    Constraint { "media.class", "=", "Stream/Input/Audio" },
    Constraint { "stream.capture.sink", "=", "true" },
    Constraint { "node.link-group", "#", "echo-cancel-*" },
  }
end

SimpleEventHook {
  name = "bigsound/node-added",
  interests = { output ("node-added"), reference ("node-added") },
  execute = function (event)
    nodes [serial (event)] = event:get_subject ()
    sync (event:get_source ())
  end
}:register ()

SimpleEventHook {
  name = "bigsound/node-removed",
  interests = { output ("node-removed"), reference ("node-removed") },
  execute = function (event)
    local key = serial (event)
    nodes [key] = nil
    if loaded [key] then
      loaded [key] = nil
      local meta = metadata (event:get_source ())
      if meta then
        meta:set (0, "hrtf.loaded." .. key, nil, nil)
      end
    end
  end
}:register ()
