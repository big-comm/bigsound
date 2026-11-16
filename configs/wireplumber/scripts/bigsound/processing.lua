-- BigSound
--
-- Loads BigSound's filter graph (the "bigsound.filter-graph" section of
-- 80-bigsound.conf) into the converter of every ALSA and Bluetooth output
-- while processing is on, and unloads it while it is off. The BigSound
-- daemon turns processing on and off in the "bigsound-devices" metadata
-- (subject 0), which only it writes and WirePlumber keeps in its state
-- directory across restarts:
--
--   enabled = true | false
--
-- Until that state is loaded no converter is touched; the nodes seen before
-- are handled once it is. Without the entry processing is off.
--
-- An echo canceller's reference stream gets the graph as well: it captures
-- the output's monitor, which carries the sound before the output's graph,
-- so without it the canceller subtracts an echo the speakers never played.
--
-- Each graph holds the impulse responses of one head model (the
-- "bigsound.hrtf-models" section, or a SOFA file the person loaded) at one
-- speaker angle of the "bigsound.hrtf-angles" section. The daemon names
-- them for a node in "bigsound-devices" as the model's name, "@", the
-- azimuth and the elevation ("KEMAR@30,15"), and this script answers in
-- the "bigsound" metadata once the graph holding them is loaded:
--
--   hrtf.model.<object.serial>  = <id>   in bigsound-devices; absent for
--                                        the graph of the section
--   hrtf.loaded.<object.serial> = <id>   in bigsound, written here
--
-- A graph loaded again starts from the controls of the section, which the
-- daemon sets once it sees the answer.
--
-- Two ids name no head model. "original" (Som original) leaves the
-- converter without a graph, so the node plays its sound as it comes;
-- "limiter" loads the "bigsound.limiter-graph" section, BigLoud alone,
-- which a Bluetooth output in Som original keeps for its codecs.
--
-- PipeWire keeps a converter's graph when WirePlumber stops. A node seen
-- for the first time while processing is off, or in Som original, has its
-- graph taken out whether or not this script loaded one.
--
-- Each output has a key, which names it to the daemon: its node.name, then
-- "::" and the name of the Route its card plays it through
-- ("alsa_output.pci-0000_00_1f.3.analog-stereo::analog-output-headphones"),
-- or the node.name alone when the card has no Route for it. pipewire-pulse
-- names the same Route the sink's active port, so the key is the
-- "<sink>::<active port>" a Pulse client builds; a jack switch on one sink
-- changes it. Once the default sink's graph is applied, the script tells
-- in the "bigsound" metadata which output that is and what it holds:
--
--   listening = { "key": <key>, "description": <node.description>,
--                 "graph": <id> }
--
-- where the id is the graph loaded ("original" for none), or "off" while
-- processing is off. The entry is absent while the default sink is no
-- ALSA or Bluetooth output.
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

-- What the daemon wrote; nil until it is loaded.
local devices = nil
-- serial → node of each output and canceller reference
local nodes = {}
-- serial → what names an output: node.name, node.description, the card's
-- bound id and the card.profile.device of the node, and the key
local outputs = {}
-- what `listening` holds, as its fields
local listening = {}
-- serials of the nodes not handled since they were seen
local unseen = {}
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
local function graph_id_of (key)
  local id = devices:get ("hrtf.model." .. key)
  if id == nil or id == ORIGINAL or graph_of (id) then
    return id or default_graph
  end
  log:warning ("unknown head model or angle '" .. id .. "': loading the first")
  return default_graph
end

-- The Route of `output`'s card that plays it: the one on its
-- card.profile.device, as pipewire-pulse picks the active port.
local function route_of (source, output)
  if output.device == nil or output.profile_device == nil then
    return nil
  end
  local device = source:call ("get-object-manager", "device"):lookup {
    Constraint { "bound-id", "=", output.device, type = "gobject" },
  }
  if device == nil then
    return nil
  end
  for param in device:iterate_params ("Route") do
    local route = param:parse ()
    if route.pod_type == "Object" and route.object_id == "Route"
        and route.properties.device == output.profile_device then
      return route.properties.name
    end
  end
  return nil
end

local function key_of (source, output)
  local route = route_of (source, output)
  return route and (output.name .. "::" .. route) or output.name
end

-- node.name of the default sink, as default-nodes chose it; nil without one.
local function default_sink (source)
  local default = source:call ("get-object-manager", "metadata"):lookup {
    Constraint { "metadata.name", "=", "default" },
  }
  local value = default and default:find (0, "default.audio.sink")
  return value and Json.Raw (value):parse ().name
end

-- Write `listening` when what it says changed.
local function publish_listening (source)
  local meta = metadata (source)
  if meta == nil then
    return
  end
  local name = default_sink (source)
  local wanted = {}
  for serial, output in pairs (outputs) do
    if output.name == name then
      local graph = loaded [serial]
      if devices == nil or devices:get ("enabled") ~= "true" then
        graph = "off"
      end
      wanted = { key = output.key, description = output.description, graph = graph }
    end
  end
  if wanted.key == listening.key and wanted.description == listening.description
      and wanted.graph == listening.graph then
    return
  end
  listening = wanted
  if wanted.key == nil then
    meta:set (0, "listening", nil, nil)
  else
    meta:set (0, "listening", "Spa:String:JSON", Json.Object (wanted):to_string ())
  end
end

local function sync (source)
  if devices == nil then
    return
  end
  local on = devices:get ("enabled") == "true"
  local meta = metadata (source)
  for key, node in pairs (nodes) do
    local id = graph_id_of (key)
    if unseen [key] then
      unseen [key] = nil
      if not on or id == ORIGINAL then
        log:info (node, "taking out any graph left in the converter")
        set_graph (node, Pod.None ())
      end
    end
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
  publish_listening (source)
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

SimpleEventHook {
  name = "bigsound/devices-changed",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "metadata-changed" },
      Constraint { "metadata.name", "=", "bigsound-devices" },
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
    local key = serial (event)
    local properties = event:get_properties ()
    nodes [key] = event:get_subject ()
    unseen [key] = true
    if properties ["media.class"] == "Audio/Sink" then
      local output = {
        name = properties ["node.name"],
        description = properties ["node.description"] or properties ["node.name"],
        device = properties ["device.id"],
        profile_device = tonumber (properties ["card.profile.device"]),
      }
      output.key = key_of (event:get_source (), output)
      outputs [key] = output
    end
    sync (event:get_source ())
  end
}:register ()

-- A Route switched on a card: a jack plugged in, or the person picking
-- another port, changes the key of the output it plays.
SimpleEventHook {
  name = "bigsound/route-changed",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "device-params-changed" },
      Constraint { "event.subject.param-id", "=", "Route" },
    },
  },
  execute = function (event)
    local source = event:get_source ()
    local device = tostring (event:get_subject () ["bound-id"])
    for _, output in pairs (outputs) do
      if output.device == device then
        output.key = key_of (source, output)
      end
    end
    publish_listening (source)
  end
}:register ()

SimpleEventHook {
  name = "bigsound/default-sink-changed",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "metadata-changed" },
      Constraint { "metadata.name", "=", "default" },
      Constraint { "event.subject.key", "=", "default.audio.sink" },
    },
  },
  execute = function (event)
    publish_listening (event:get_source ())
  end
}:register ()

SimpleEventHook {
  name = "bigsound/node-removed",
  interests = { output ("node-removed"), reference ("node-removed") },
  execute = function (event)
    local key = serial (event)
    nodes [key] = nil
    unseen [key] = nil
    outputs [key] = nil
    if loaded [key] then
      loaded [key] = nil
      local meta = metadata (event:get_source ())
      if meta then
        meta:set (0, "hrtf.loaded." .. key, nil, nil)
      end
    end
    publish_listening (event:get_source ())
  end
}:register ()
