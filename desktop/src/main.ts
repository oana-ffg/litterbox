import { getCurrentWindow } from "@tauri-apps/api/window";
import { mount } from "svelte";
import App from "./App.svelte";
import Panel from "./Panel.svelte";
import "./style.css";

const component = getCurrentWindow().label === "panel" ? Panel : App;
mount(component, { target: document.getElementById("app")! });
