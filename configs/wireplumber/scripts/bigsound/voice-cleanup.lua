-- BigSound
--
-- Voice cleanup: links the playback streams the person chose to
-- "output-biglinux", the noise filter sink of the BigLinux microphone app.
--
-- The BigSound daemon writes the choices into the "bigsound" metadata
-- (subject 0), and this hook reads them each time WirePlumber picks a
-- stream's target:
--
--   voice.stream.<object.serial> = 1 | 0   this stream, chosen or refused
--   voice.program.<program>      = 1       every stream of the program
--
-- <program> is application.process.binary, else application.name. A stream's
-- own entry wins over its program's.
--
-- The target is chosen here, ahead of find-defined-target, instead of
-- through target.object in the default metadata: state-stream.lua stores
-- such a move per application, so every later tab of the browser would
-- follow the one chosen, and a target it restores would win over the
-- choice. Without the filter sink (off, starting or crashed) the hook
-- leaves the stream to the default target logic.

lutils = require ("linking-utils")
cutils = require ("common-utils")
log = Log.open_topic ("s-bigsound")

local FILTER_SINK = "output-biglinux"
local METADATA = "bigsound"

local function chosen (source, node)
  local metadata = source:call ("get-object-manager", "metadata"):lookup {
    Constraint { "metadata.name", "=", METADATA },
  }
  if metadata == nil then
    return false
  end
  local props = node.properties
  local stream = metadata:find (0, "voice.stream." .. tostring (props ["object.serial"]))
  if stream ~= nil then
    return stream == "1"
  end
  local program = props ["application.process.binary"] or props ["application.name"]
  return program ~= nil and metadata:find (0, "voice.program." .. program) == "1"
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
      Constraint { "metadata.name", "=", METADATA },
      Constraint { "event.subject.key", "#", "voice.*" },
    },
  },
  execute = function (event)
    event:get_source ():call ("schedule-rescan", "linking")
  end
}:register ()
