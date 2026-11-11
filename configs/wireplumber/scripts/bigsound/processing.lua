-- BigSound
--
-- Loads BigSound's filter graph (the "bigsound.filter-graph" section of
-- 80-bigsound.conf) into the converter of every ALSA and Bluetooth output
-- while a node named "bigsound-processing" exists, and unloads it when the
-- last such node goes. The BigSound daemon creates that node to turn
-- processing on and destroys it to turn processing off.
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

local section = Conf.get_section_as_json ("bigsound.filter-graph")
if section == nil then
  log:warning ("no bigsound.filter-graph section: BigSound processes nothing")
  return
end
local graph = section:to_string ()

-- serials of the nodes named PROCESSING_NODE
local switches = {}
-- serial → node of each output
local outputs = {}
-- serials of the outputs holding the graph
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

local function sync ()
  local on = next (switches) ~= nil
  for key, node in pairs (outputs) do
    if on and not loaded [key] then
      log:info (node, "loading the BigSound graph")
      set_graph (node, graph)
      loaded [key] = true
    elseif not on and loaded [key] then
      log:info (node, "unloading the BigSound graph")
      set_graph (node, Pod.None ())
      loaded [key] = nil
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
    sync ()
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
    sync ()
  end
}:register ()

-- device.api is set by the ALSA and BlueZ device plugins; virtual sinks
-- (filters, loopbacks, network and pipe sinks) have none.
SimpleEventHook {
  name = "bigsound/output-added",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "node-added" },
      Constraint { "media.class", "=", "Audio/Sink" },
      Constraint { "device.api", "c", "alsa", "bluez5" },
    },
  },
  execute = function (event)
    outputs [serial (event)] = event:get_subject ()
    sync ()
  end
}:register ()

SimpleEventHook {
  name = "bigsound/output-removed",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "node-removed" },
      Constraint { "media.class", "=", "Audio/Sink" },
      Constraint { "device.api", "c", "alsa", "bluez5" },
    },
  },
  execute = function (event)
    local key = serial (event)
    outputs [key] = nil
    loaded [key] = nil
  end
}:register ()
