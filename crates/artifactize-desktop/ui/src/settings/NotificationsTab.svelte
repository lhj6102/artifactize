<script lang="ts">
  // Notifications (J-SET-NOTIFY): whether the window tells the system when a Chat turn ends or
  // waits for the person, or a scheduled verify ends RED or ERROR, while the window is in the
  // background. Off until turned on; the window keeps the choice across launches.
  import { getAppState } from "../shell/app.svelte";

  const { notices } = getAppState();
</script>

<section aria-labelledby="notify-title">
  <h2 id="notify-title">Chat and schedules</h2>
  <div class="row">
    <label>
      <input type="checkbox" checked={notices.on} onchange={(event) => notices.set(event.currentTarget.checked)} />
      Notify when an agent finishes or waits for you, or a scheduled verify ends RED or ERROR, while the window is in the background
    </label>
  </div>
</section>
