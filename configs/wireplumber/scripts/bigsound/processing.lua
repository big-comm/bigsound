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
-- "bigsound.hrtf-models" section, or a SOFA file the person loaded). The
-- daemon names the model of a node in the "bigsound" metadata (subject 0),
-- and this script answers once the graph holding it is loaded:
--
--   hrtf.model.<object.serial>  = <name>   written by the daemon; absent
--                                          for the first model
--   hrtf.loaded.<object.serial> = <name>   written here
--
-- A graph loaded again starts from the controls of the section, which the
-- daemon sets once it sees the answer.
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

-- name → graph of each head model. The section's graph holds the first
-- model's impulse responses; another model's graph takes its files in
-- place of those.
local models = Conf.get_section_as_json ("bigsound.hrtf-models")
models = models and models:parse () or {}
if models [1] == nil then
  log:warning ("no bigsound.hrtf-models section: one head model only")
  models = { { name = "", hrir = "" } }
end
local default_model = models [1].name
-- Plain text, not a Lua pattern: every punctuation character escaped.
local default_hrir = models [1].hrir:gsub ("%p", "%%%0")
local graphs = {}
for index, model in ipairs (models) do
  graphs [model.name] = index == 1 and graph
      or graph:gsub (default_hrir, (model.hrir:gsub ("%%", "%%%%")))
end

-- serials of the nodes named PROCESSING_NODE
local switches = {}
-- serial → node of each output and canceller reference
local nodes = {}
-- serial → head model of the graph each node holds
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

-- The graph of model `name`, or nil for a name that is no model.
local function graph_of (name)
  local sha256 = name:match ("^sofa:(" .. string.rep ("[0-9a-f]", 64) .. ")$")
  if graphs [name] == nil and sha256 then
    -- Escaped for the JSON string it lands in, then for gsub.
    local hrir = (data_home .. "/bigsound/hrtf/" .. sha256 .. "/hrir")
        :gsub ('[\\"]', '\\%0')
    graphs [name] = graph:gsub (default_hrir, (hrir:gsub ("%%", "%%%%")))
  end
  return graphs [name]
end

-- The head model the daemon names for node `key`, else the first.
local function model_of (meta, key)
  local name = meta and meta:find (0, "hrtf.model." .. key)
  if name == nil or graph_of (name) then
    return name or default_model
  end
  log:warning ("unknown head model '" .. name .. "': loading the first")
  return default_model
end

local function sync (source)
  local on = next (switches) ~= nil
  local meta = metadata (source)
  for key, node in pairs (nodes) do
    local model = model_of (meta, key)
    if on and loaded [key] ~= model then
      log:info (node, "loading the BigSound graph, head model '" .. model .. "'")
      set_graph (node, graphs [model])
      loaded [key] = model
      if meta then
        meta:set (0, "hrtf.loaded." .. key, "Spa:String", model)
      end
    elseif not on and loaded [key] then
      log:info (node, "unloading the BigSound graph")
      set_graph (node, Pod.None ())
      loaded [key] = nil
      if meta then
        meta:set (0, "hrtf.loaded." .. key, nil, nil)
      end
    end
  end
end

SimpleEventHook {
  name = "bigsound/switch-added",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "node-added" },
      Constraint { "node.name", "=", PROCESSING_NODE },
    },
  },
  execute = function (event)
    switches [serial (event)] = true
    sync (event:get_source ())
  end
}:register ()

SimpleEventHook {
  name = "bigsound/switch-removed",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "node-removed" },
      Constraint { "node.name", "=", PROCESSING_NODE },
    },
  },
  execute = function (event)
    switches [serial (event)] = nil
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
