import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import App from './App.tsx'
import { installZoom } from './lib/zoom'

// Cmd + / Cmd − / Cmd 0 zoom the whole app; the size is remembered.
installZoom()

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>
)
