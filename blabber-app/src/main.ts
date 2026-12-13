import { createApp } from "vue";
import { createPinia } from 'pinia';
import router from './router'

import './main.css';
import { installPixelLines } from '@/lib/pixel-ui';
import App from "./App.vue";

installPixelLines();

const app = createApp(App);
app.use(createPinia());
app.use(router);
app.mount('#app');
