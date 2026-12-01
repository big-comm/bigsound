-- BigSound
--
-- Voice cleanup: links the playback streams the person chose to
-- "output-biglinux", the sink of the Clearer voice filter, which processing.lua
-- makes while a stream is chosen.
--
-- The choices are subject-0 entries, which this hook reads each time
-- WirePlumber picks a stream's target:
--
--   in "bigsound-devices", which BigSound's writers keep in line with
--   ~/.config/bigsound/voice-programs.json:
--   voice.program.<program>      = 1       every stream of the program
--
--   in "bigsound", which only BigSound's window writes, while it is open:
--   voice.stream.<object.serial> = 1 | 0   this stream, chosen or refused
--
-- <program> is application.process.binary, else application.name. A stream's
-- own entry wins over its program's. A stream that ends takes its entry
-- with it, so a window that did not close leaves none behind.
--
-- The target is chosen here, ahead of find-defined-target, instead of
-- through target.object in the default metadata: state-stream.lua stores
-- such a move per application, so every later tab of the browser would
-- follow the one chosen, and a target it restores would win over the
-- choice. Without the filter sink (off, starting or refused) the hook
-- leaves the stream to the default target logic.

lutils = require ("linking-utils")
cutils = require ("common-utils")
log = Log.open_topic ("s-bigsound")

local FILTER_SINK = "output-biglinux"
local STREAMS = "bigsound"
local PROGRAMS = "bigsound-devices"

local function metadata (source, name)
  return source:call ("get-object-manager", "metadata"):lookup {
    Constraint { "metadata.name", "=", name },
  }
end

local function chosen (source, node)
  local props = node.properties
  local streams = metadata (source, STREAMS)
  local stream = streams and
      streams:find (0, "voice.stream." .. tostring (props ["object.serial"]))
  if stream ~= nil then
    return stream == "1"
  end
  local programs = metadata (source, PROGRAMS)
  local program = props ["application.process.binary"] or props ["application.name"]
  return programs ~= nil and program ~= nil and
      programs:find (0, "voice.program." .. program) == "1"
end

SimpleEventHook {
  name = "bigsound/voice-cleanup-target",
  before = "linking/find-defined-target",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "select-target" },
    },
  },
  execute = function (event)
    local source, om, si, si_props, si_flags, target =
        lutils:unwrap_select_target_event (event)

    if target or si_props ["media.class"] ~= "Stream/Output/Audio" or
        cutils.parseBool (si_props ["node.dont-move"]) then
      return
    end
    local node = si:get_associated_proxy ("node")
    if node.properties ["node.link-group"] ~= nil or not chosen (source, node) then
      return
    end

    local sink = om:lookup {
      type = "SiLinkable",
      Constraint { "node.name", "=", FILTER_SINK },
      Constraint { "media.class", "=", "Audio/Sink" },
    }
    if sink == nil or not lutils.canLink (si_props, sink) then
      return
    end
    local compatible, can_passthrough = lutils.checkPassthroughCompatibility (si, sink)
    if not compatible then
      return
    end

    -- A defined target keeps get-filter-from-target from swapping the sink
    -- for a smart filter in front of the default device.
    si_flags.has_defined_target = true
    si_flags.has_node_defined_target = false
    si_flags.can_passthrough = can_passthrough
    event:set_data ("target", sink)
    log:info (si, "voice cleanup: linking to " .. FILTER_SINK)
  end
}:register ()

-- A new choice relinks the streams it concerns.
SimpleEventHook {
  name = "bigsound/voice-cleanup-changed",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "metadata-changed" },
      Constraint { "metadata.name", "c", STREAMS, PROGRAMS },
      Constraint { "event.subject.key", "#", "voice.*" },
    },
  },
  execute = function (event)
    event:get_source ():call ("schedule-rescan", "linking")
  end
}:register ()

-- A stream that ends drops its own entry: no process of BigSound's stays
-- to clear the choices of a window that did not close.
SimpleEventHook {
  name = "bigsound/voice-cleanup-stream-removed",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "node-removed" },
      Constraint { "media.class", "=", "Stream/Output/Audio", type = "pw-global" },
    },
  },
  execute = function (event)
    -- The node gone has no properties left; the event keeps its global's.
    local serial = event:get_properties () ["object.serial"]
    local streams = metadata (event:get_source (), STREAMS)
    local key = "voice.stream." .. tostring (serial)
    if serial ~= nil and streams ~= nil and streams:find (0, key) ~= nil then
      streams:set (0, key, nil, nil)
    end
  end
}:register ()
