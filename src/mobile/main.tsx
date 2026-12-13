import React from "react";
import ReactDOM from "react-dom/client";
import MobileApp from "./MobileApp";
import "../styles/tokens.css";
import "../styles/global.css";
import "../styles/components.css";
import "./mobile.css";

ReactDOM.createRoot(document.getElementById("root")!).render(<React.StrictMode><MobileApp /></React.StrictMode>);
