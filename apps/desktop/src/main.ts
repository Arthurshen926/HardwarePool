import { createApp } from "vue";

import App from "./App.vue";
import AudioMixer from "./components/AudioMixer.vue";
import {createCapyIOApi} from "./lib/api";
import "./styles.css";
import "./styles/interface.css";

if (new URLSearchParams(location.search).get("view") === "audio-mixer") {
  createApp(AudioMixer, {api: createCapyIOApi()}).mount("#app");
} else {
  createApp(App).mount("#app");
}
