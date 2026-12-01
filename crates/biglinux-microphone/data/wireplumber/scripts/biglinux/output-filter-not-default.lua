-- BigSound microphone filter
--
-- Keep output-biglinux out of the default node selection.
--
-- output-biglinux is the sink BigSound moves chosen programs and browser tabs
-- into. The chain behind it reads its monitor and plays the result on the
-- default output, so as the default itself it would play into its own input:
-- a loop, and every other program on the system routed through a filter the
-- person chose for a few of them.
--
-- Instead of fighting over default.configured.audio.sink, drop output-biglinux
-- from the candidate list before WirePlumber's own select-default-node hooks
-- run. The stock logic then works unchanged: a configured output-biglinux is
-- just unavailable, so the stored history and the priorities pick the physical
-- output, exactly as if it had never been selected.

log = Log.open_topic ("s-biglinux-output-filter")

local OUTPUT_FILTER_NODE_NAME = "output-biglinux"

SimpleEventHook {
  name = "biglinux/output-filter-not-default",
  before = { "default-nodes/find-selected-default-node",
             "default-nodes/find-stored-default-node",
             "default-nodes/find-best-default-node",
             "default-nodes/apply-default-node" },
  interests = {
    EventInterest {
      Constraint { "event.type", "=", "select-default-node" },
    },
  },
  execute = function (event)
    local available_nodes = event:get_data ("available-nodes")

    available_nodes = available_nodes and available_nodes:parse ()
    if not available_nodes then
      return
    end

    local kept = {}
    local dropped = false

    for _, node_props in ipairs (available_nodes) do
      if node_props ["node.name"] == OUTPUT_FILTER_NODE_NAME then
        dropped = true
      else
        table.insert (kept, Json.Object (node_props))
      end
    end

    if dropped then
      local props = event:get_properties ()
      log:debug ("not offering " .. OUTPUT_FILTER_NODE_NAME .. " as default " ..
          tostring (props ["default-node.type"]))
      event:set_data ("available-nodes", Json.Array (kept))
    end
  end
}:register ()
