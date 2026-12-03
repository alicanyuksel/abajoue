import React from "react";
import ReactDOM from "react-dom/client";

import "./styles/theme.css";
import "./styles/base.css";
import "./styles/history.css";
import "./styles/lock.css";
import "./styles/settings.css";
import "./styles/update.css";

import App from "./App";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
