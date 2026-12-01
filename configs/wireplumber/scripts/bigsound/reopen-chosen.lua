-- BigSound
--
-- Reopens the card of the output or input the person chose when its node
-- has no ports. At boot the login screen's PipeWire may hold a card while
-- the person's own starts, and a card it held makes its node without
-- ports: WirePlumber then plays elsewhere for the whole session while the
-- choice still stands. Switching the card's profile off and back makes the
-- node again, with its ports.
--
-- Once per WirePlumber start for each of the default.configured.audio.sink
-- and default.configured.audio.source choices: WAIT ms after the chosen node
-- appears, a moment its ports normally take, the node seen then, and still
-- there with no port, has its card's profile set off and back to the one
-- it was on. Neither is saved, so WirePlumber never stores the card off.

log = Log.open_topic ("s-bigsound-reopen")

local WAIT = 2000

-- media.class → the default.configured key that names the chosen node
local CHOICES = {
  ["Audio/Sink"] = "default.configured.audio.sink",
  ["Audio/Source"] = "default.configured.audio.source",
}

-- media.class → true once its chosen node was seen this start
local seen = {}

local function chosen_name (source, key)
  local default = source:call ("get-object-manager", "metadata"):lookup {
    Constraint { "metadata.name", "=", "default" },
  }
  local value = default and default:find (0, key)
  -- Any client may write the key, so its value may be no object.
  local parsed = value and Json.Raw (value):parse ()
  return type (parsed) == "table" and type (parsed.name) == "string" and parsed.name or nil
end

local function profile_index (device, id, name)
  for param in device:iterate_params (id) do
    local profile = param:parse ()
    if profile.pod_type == "Object"
        and (name == nil or profile.properties.name == name) then
      return profile.properties.index
    end
  end
  return nil
end

local function set_profile (device, index)
  device:set_param ("Profile", Pod.Object {
    "Spa:Pod:Object:Param:Profile", "Profile",
    index = index,
  })
end

-- Reopen the card of node `node` (its ids taken when it appeared) when it
-- is still there and has no port.
local function reopen (source, node)
  local proxy = source:call ("get-object-manager", "node"):lookup {
    Constraint { "bound-id", "=", node.id, type = "gobject" },
  }
  if proxy == nil or proxy.properties ["object.serial"] ~= node.serial then
    return
  end
  local ports = node.input and proxy:get_n_input_ports () or proxy:get_n_output_ports ()
  if ports > 0 then
    return
  end
  local device = source:call ("get-object-manager", "device"):lookup {
    Constraint { "bound-id", "=", node.device, type = "gobject" },
  }
  local off = device and profile_index (device, "EnumProfile", "off")
  local selected = device and profile_index (device, "Profile")
  if off == nil or selected == nil or selected == off then
    return
  end
  log:info (proxy, "the chosen " .. node.name .. " has no ports: reopening its card")
  set_profile (device, off)
  set_profile (device, selected)
end

-- Note `proxy`, a node of media.class `class`, when it is the chosen one
-- and none was noted this start, and look at it again WAIT ms later.
local function watch (source, class, proxy)
  local properties = proxy.properties
  local name = properties ["node.name"]
  if seen [class] or name == nil or name ~= chosen_name (source, CHOICES [class]) then
    return
  end
  seen [class] = true
  local node = {
    name = name,
    id = tostring (proxy ["bound-id"]),
    serial = properties ["object.serial"],
    device = properties ["device.id"],
    input = class == "Audio/Sink",
  }
  Core.timeout_add (WAIT, function ()
    reopen (source, node)
    return false
  end)
end

SimpleEventHook {
  name = "bigsound/reopen-chosen-node",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "node-added" },
      Constraint { "media.class", "c", "Audio/Sink", "Audio/Source" },
      Constraint { "device.id", "+" },
    },
  },
  execute = function (event)
    local class = event:get_properties () ["media.class"]
    watch (event:get_source (), class, event:get_subject ())
  end
}:register ()

-- The choice restored after its node appeared.
SimpleEventHook {
  name = "bigsound/reopen-chosen-choice",
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "metadata-changed" },
      Constraint { "metadata.name", "=", "default" },
      Constraint { "event.subject.key", "c", CHOICES ["Audio/Sink"], CHOICES ["Audio/Source"] },
    },
  },
  execute = function (event)
    local source = event:get_source ()
    for class, key in pairs (CHOICES) do
      local name = chosen_name (source, key)
      local proxy = name and source:call ("get-object-manager", "node"):lookup {
        Constraint { "node.name", "=", name },
        Constraint { "media.class", "=", class },
        Constraint { "device.id", "+" },
      }
      if proxy then
        watch (source, class, proxy)
      end
    end
  end
}:register ()
