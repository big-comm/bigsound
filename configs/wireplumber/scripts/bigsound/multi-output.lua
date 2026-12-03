-- BigSound
--
-- Plays on several outputs at once, without a virtual sink, while the
-- `multi-output` entry of the "bigsound-devices" metadata, which BigSound's
-- writers keep in line with ~/.config/bigsound, names two or more outputs:
--
--   multi-output = { "outputs": [ <node.name>, ... ], "sync_ms": <ms> }
--
-- Every playback stream WirePlumber linked to the default sink also gets a
-- link from each of its ports to the port of the same channel of every other
-- output named there: the extra outputs. A stream with a target of its own
-- (target.object in the default metadata, as BigSound's Programs page and
-- state-stream.lua write it, or in its properties) keeps only that target.
-- The links follow streams, outputs and the default sink as they come and
-- go; without the entry this script removes the links it made and nothing
-- else.
--
-- The outputs a stream plays on, the default sink and the extra ones, have
-- the "bigsound.sync-graph" section, PipeWire's builtin delay, in their
-- converters while the entry stands, in a slot of its own beside
-- processing.lua's graph, which keeps running. Each waits for the slowest:
-- its delay is the slowest output's latency less its own, as the Latency
-- params of its input ports report it (doc/dox/internals/latency.dox),
-- plus "sync_ms" on each extra output, less what all of them would wait,
-- within the section's max-delay. A latency or sync_ms that changes moves
-- the delays without loading the graph again. PipeWire keeps a converter's
-- graphs when WirePlumber stops: an output seen for the first time in a run
-- loses a delay left from before.

log = Log.open_topic ("s-bigsound-multi")
cutils = require ("common-utils")

local ENTRY = "multi-output"
-- The order above processing.lua's GRAPH_KEY (see there).
local SLOT = "audioconvert.filter-graph.8"
-- Where earlier releases loaded the delay, taken out of each output once a
-- run only where processing.lua's state marks this PipeWire as one they ran
-- with (see its `legacy_graph`); the configuration loads that script first.
local LEGACY_SLOT = "audioconvert.filter-graph.101"
local CONTROL = "sync:Delay (s)"
-- A rate and quantum for latencies counted in them, while the settings
-- metadata names none.
local RATE, QUANTUM = 48000, 1024

local section = Conf.get_section_as_json ("bigsound.sync-graph")
if section == nil then
  log:warning ("no bigsound.sync-graph section: no output plays together with another")
  return
end
local sync_graph = section:to_string ()
local max_delay = section:parse ().nodes [1].config ["max-delay"]
local last_run = State ("bigsound-pipewire"):load ()
local legacy_slot = last_run.cookie == tostring (Core.get_info ().cookie) and last_run.legacy == "true"

-- sink serial → { seconds } while its converter holds the delay
local delayed = {}
-- sink serials seen in this run, whose leftover delay graph is gone
local seen = {}
-- "<stream serial>><sink serial>" → the links this script made for it
local made = {}
-- port id → seconds its Latency param reports downstream, once read
local latencies = {}
-- port ids whose param changes are followed
local watched = {}

local function metadata (source, name)
  return source:call ("get-object-manager", "metadata"):lookup {
    Constraint { "metadata.name", "=", name },
  }
end

local function set_props (proxy, values)
  proxy:set_params ("Props", Pod.Object {
    "Spa:Pod:Object:Param:Props", "Props",
    params = Pod.Struct (values)
  })
end

-- The node.names `multi-output` names, as a set; nil while it names fewer
-- than two. The entry is text a file holds: only strings are taken.
local function chosen (source)
  local devices = metadata (source, "bigsound-devices")
  local value = devices and devices:find (0, ENTRY)
  local entry = value and Json.Raw (value):parse ()
  if type (entry) ~= "table" or type (entry.outputs) ~= "table" then
    return nil, 0
  end
  local names, count = {}, 0
  for _, name in ipairs (entry.outputs) do
    if type (name) == "string" and not names [name] then
      names [name] = true
      count = count + 1
    end
  end
  local sync_ms = math.tointeger (entry.sync_ms) or 0
  return count >= 2 and names or nil, math.max (-200, math.min (200, sync_ms))
end

-- Any client may write the key, so its value may be no object.
local function default_sink_name (source)
  local default = metadata (source, "default")
  local value = default and default:find (0, "default.audio.sink")
  local parsed = value and Json.Raw (value):parse ()
  return type (parsed) == "table" and type (parsed.name) == "string" and parsed.name or nil
end

-- Whether stream `node` was sent somewhere on purpose, with the one target
-- WirePlumber's find-defined-target picks: the default metadata's
-- `target.object`, else its `target.node`, over the stream's own
-- `target.object`, else `node.target`, unless streams may not be moved or
-- this one may not; "-1" in the metadata clears a target the stream names.
local function targeted (source, node)
  local props = node.properties
  local target = props ["target.object"] or props ["node.target"]
  local default = metadata (source, "default")
  if default and Settings.get_boolean ("linking.allow-moving-streams")
      and not cutils.parseBool (props ["node.dont-move"]) then
    local id = node ["bound-id"]
    local chosen = default:find (id, "target.object") or default:find (id, "target.node")
    if chosen ~= nil then
      target = chosen
    end
  end
  return target ~= nil and target ~= "" and target ~= "-1"
end

local function linked (source, from, into)
  return source:call ("get-object-manager", "link"):lookup {
    Constraint { "link.output.node", "=", tostring (from), type = "pw-global" },
    Constraint { "link.input.node", "=", tostring (into), type = "pw-global" },
  } ~= nil
end

local function ports_of (source, node, direction)
  local ports = {}
  for port in source:call ("get-object-manager", "port"):iterate {
    Constraint { "node.id", "=", tostring (node), type = "pw" },
    Constraint { "port.direction", "=", direction, type = "pw" },
  } do
    if port.properties ["port.monitor"] ~= "true" then
      table.insert (ports, port)
    end
  end
  return ports
end

-- Link each port of stream `stream` to the port of the same channel of
-- sink `sink`, for `pair`; the links made. One that fails forgets the
-- pair's, so the next change links it again.
local function link (source, pair, stream, sink)
  local inputs = {}
  for _, port in ipairs (ports_of (source, sink, "in")) do
    inputs [port.properties ["audio.channel"]] = port ["bound-id"]
  end
  local links = {}
  for _, port in ipairs (ports_of (source, stream, "out")) do
    local input = inputs [port.properties ["audio.channel"]]
    if input then
      local made_link = Link ("link-factory", {
        ["link.output.node"] = tostring (stream), ["link.output.port"] = tostring (port ["bound-id"]),
        ["link.input.node"] = tostring (sink), ["link.input.port"] = tostring (input),
        ["object.linger"] = "false",
      })
      made_link:activate (Feature.Proxy.BOUND, function (_, e)
        if e then
          log:info ("a link to an extra output failed: " .. tostring (e))
          made [pair] = nil
        end
      end)
      table.insert (links, made_link)
    end
  end
  return links
end

local function unlink (pair)
  for _, made_link in ipairs (made [pair]) do
    made_link:request_destroy ()
  end
  made [pair] = nil
end

-- Seconds of the Latency `param`, a downstream (input) one; nil for
-- another.
local function seconds_of (source, param)
  local latency = param:parse ()
  local properties = latency.properties or {}
  if tostring (properties.direction):lower () ~= "input" then
    return nil
  end
  local settings = metadata (source, "settings")
  local function setting (key, fallback)
    local value = settings and tonumber ((settings:find (0, key)))
    return value and value > 0 and value or fallback
  end
  local rate = setting ("clock.force-rate", setting ("clock.rate", RATE))
  local quantum = setting ("clock.force-quantum", setting ("clock.quantum", QUANTUM))
  return (properties.maxQuantum or 0) * quantum / rate + (properties.maxRate or 0) / rate
      + (properties.maxNs or 0) / 1e9
end

local resync

-- Read the latency of input port `port`, and again whenever its params
-- change; each reading syncs the delays again.
local function watch (port)
  local id = port ["bound-id"]
  local function read ()
    port:enum_params ("Latency", function (params)
      local source = Plugin.find ("standard-event-source")
      if params == nil or source == nil then
        return
      end
      local seconds = nil
      for param in params:iterate () do
        seconds = seconds_of (source, param) or seconds
      end
      if seconds ~= latencies [id] then
        latencies [id] = seconds
        resync (source)
      end
    end)
  end
  if not watched [id] then
    watched [id] = true
    port:connect ("notify::param-info", read)
    read ()
  end
end

-- The latency of sink `sink`, the most of its input ports; nil until one
-- is read.
local function latency_of (source, sink)
  local most = nil
  for _, port in ipairs (ports_of (source, sink ["bound-id"], "in")) do
    watch (port)
    local seconds = latencies [port ["bound-id"]]
    if seconds then
      most = math.max (most or 0, seconds)
    end
  end
  return most
end

-- Bring the delay graph of sink `sink` (serial `key`) to `seconds`, or
-- out of its converter for nil.
local function delay (key, sink, seconds)
  local now = delayed [key]
  if legacy_slot and not seen [key] then
    log:info (sink, "taking out a delay left at " .. LEGACY_SLOT)
    set_props (sink, { LEGACY_SLOT, Pod.None () })
  end
  if seconds == nil then
    if now or not seen [key] then
      set_props (sink, { SLOT, Pod.None () })
      delayed [key] = nil
    end
  elseif now == nil then
    log:info (sink, "loading the delay that keeps it in time with the other outputs")
    set_props (sink, { SLOT, sync_graph })
    -- PipeWire drops controls sent in the update that loads a graph.
    set_props (sink, { CONTROL, seconds })
    delayed [key] = { seconds = seconds }
  elseif now.seconds ~= seconds then
    set_props (sink, { CONTROL, seconds })
    now.seconds = seconds
  end
  seen [key] = true
end

resync = function (source)
  local names, sync_ms = chosen (source)
  local default_name = default_sink_name (source)
  local sinks, default = {}, nil
  for node in source:call ("get-object-manager", "node"):iterate {
    Constraint { "media.class", "=", "Audio/Sink" },
    Constraint { "device.api", "+", type = "pw" },
  } do
    local name = node.properties ["node.name"]
    if names and name == default_name then
      default = node
    elseif names and names [name] then
      table.insert (sinks, node)
    end
  end

  local wanted = {}
  if default then
    for stream in source:call ("get-object-manager", "node"):iterate {
      Constraint { "media.class", "=", "Stream/Output/Audio" },
    } do
      local id = stream ["bound-id"]
      if linked (source, id, default ["bound-id"]) and not targeted (source, stream) then
        for _, sink in ipairs (sinks) do
          local pair = stream.properties ["object.serial"] .. ">" .. sink.properties ["object.serial"]
          wanted [pair] = true
          if made [pair] == nil and not linked (source, id, sink ["bound-id"]) then
            -- None before the sink has ports; their port-added links it.
            local links = link (source, pair, id, sink ["bound-id"])
            made [pair] = links [1] and links or nil
          end
        end
      end
    end
  end
  for pair in pairs (made) do
    if not wanted [pair] then
      unlink (pair)
    end
  end

  local together = {}
  if default and sinks [1] then
    together = { default, table.unpack (sinks) }
  end
  local waits, least = {}, math.huge
  local slowest = 0
  for _, sink in ipairs (together) do
    slowest = math.max (slowest, latency_of (source, sink) or 0)
  end
  for _, sink in ipairs (together) do
    local wait = slowest - (latency_of (source, sink) or slowest)
    if sink ~= default then
      wait = wait + sync_ms / 1000
    end
    waits [sink] = wait
    least = math.min (least, wait)
  end
  local present = {}
  for sink, wait in pairs (waits) do
    local key = sink.properties ["object.serial"]
    present [key] = true
    delay (key, sink, math.max (0, math.min (max_delay, wait - least)))
  end
  for node in source:call ("get-object-manager", "node"):iterate {
    Constraint { "media.class", "=", "Audio/Sink" },
    Constraint { "device.api", "+", type = "pw" },
  } do
    local key = node.properties ["object.serial"]
    if not present [key] then
      delay (key, node, nil)
    end
  end
end

local function changed (name, interests)
  SimpleEventHook {
    name = "bigsound/multi-output-" .. name,
    interests = interests,
    execute = function (event)
      resync (event:get_source ())
    end
  }:register ()
end

changed ("chosen", {
  EventInterest {
    Constraint { "event.type", "=", "metadata-changed" },
    Constraint { "metadata.name", "=", "bigsound-devices" },
    Constraint { "event.subject.key", "=", ENTRY },
  },
})

changed ("default", {
  EventInterest {
    Constraint { "event.type", "=", "metadata-changed" },
    Constraint { "metadata.name", "=", "default" },
    Constraint { "event.subject.key", "c", "default.audio.sink", "target.object", "target.node" },
  },
})

-- Whether streams may move decides which targets count.
Settings.subscribe ("linking.allow-moving-streams", function ()
  local source = Plugin.find ("standard-event-source")
  if source ~= nil then
    resync (source)
  end
end)

-- A stream linked, moved or gone; a sink or its ports coming or going.
changed ("graph", {
  EventInterest {
    Constraint { "event.type", "c", "link-added", "link-removed" },
  },
  EventInterest {
    Constraint { "event.type", "c", "node-added", "node-removed" },
    Constraint { "media.class", "c", "Audio/Sink", "Stream/Output/Audio" },
  },
  EventInterest {
    Constraint { "event.type", "=", "port-added" },
    Constraint { "port.direction", "=", "in" },
  },
})

-- A delay loaded while its output was suspended starts with the output,
-- but the control sent with it is lost: send it again.
SimpleEventHook {
  name = "bigsound/multi-output-started",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "node-state-changed" },
      Constraint { "media.class", "=", "Audio/Sink" },
    },
  },
  execute = function (event)
    local sink = event:get_subject ()
    local now = delayed [sink.properties ["object.serial"]]
    if now and event:get_properties () ["event.subject.new-state"] ~= "suspended" then
      set_props (sink, { CONTROL, now.seconds })
    end
  end
}:register ()

-- A node gone takes its links and ports with it.
SimpleEventHook {
  name = "bigsound/multi-output-forget",
  interests = {
    EventInterest {
      Constraint { "event.type", "c", "node-removed", "port-removed" },
    },
  },
  execute = function (event)
    local properties = event:get_properties ()
    if properties ["event.type"] == "port-removed" then
      local id = tonumber (properties ["object.id"])
      watched [id], latencies [id] = nil, nil
      return
    end
    local key = properties ["object.serial"]
    if key == nil then
      return
    end
    delayed [key], seen [key] = nil, nil
    for pair in pairs (made) do
      local stream, sink = pair:match ("^(%d+)>(%d+)$")
      if stream == key or sink == key then
        made [pair] = nil
      end
    end
  end
}:register ()
