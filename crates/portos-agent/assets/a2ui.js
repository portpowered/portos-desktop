// The droid's A2UI renderer: draws the generative-ui surface the worker holds
// (GET /v1/surface/events) in a panel over or beside the face, and sends a
// click on a Button back (POST /v1/surface/action) as the surface and button
// ids only: the worker reads the action from the surface it holds.
//
// Safety: only the catalog's components are drawn, from DOM nodes built here;
// every text goes in as textContent or an attribute, never as HTML. Markdown
// is read for headings and emphasis only. Images load from https:// only.
// The worker has already checked the surface against the catalog; this file
// checks again what it draws, so a bad surface draws nothing rather than
// something else.
//
// window.DroidA2ui = { create, render, markdown, icons } is for the tests
// (tests/a2ui.test.js); the page's own wiring is at the end.
(function () {
  "use strict";

  const TV_CATALOG = "https://portoperatingsystem.com/a2ui/catalogs/tv/v1/catalog.json";
  const SVG = "http://www.w3.org/2000/svg";
  const MAX_DEPTH = 32;

  // Material icon outlines (24 px grid, Apache 2.0), the names the interface
  // lists. Most are Echo's (web/screen/src/a2ui/basic/icon.ts).
  const ICONS = {
    accountCircle:
      "M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm0 3c1.66 0 3 1.34 3 3s-1.34 3-3 3-3-1.34-3-3 1.34-3 3-3zm0 14.2c-2.5 0-4.71-1.28-6-3.22.03-1.99 4-3.08 6-3.08 1.99 0 5.97 1.09 6 3.08-1.29 1.94-3.5 3.22-6 3.22z",
    add: "M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6v2z",
    arrowBack: "M20 11H7.83l5.59-5.59L12 4l-8 8 8 8 1.41-1.41L7.83 13H20v-2z",
    arrowForward: "M12 4l-1.41 1.41L16.17 11H4v2h12.17l-5.58 5.59L12 20l8-8z",
    attachFile:
      "M16.5 6v11.5c0 2.21-1.79 4-4 4s-4-1.79-4-4V5c0-1.38 1.12-2.5 2.5-2.5s2.5 1.12 2.5 2.5v10.5c0 .55-.45 1-1 1s-1-.45-1-1V6H10v9.5c0 1.38 1.12 2.5 2.5 2.5s2.5-1.12 2.5-2.5V5c0-2.21-1.79-4-4-4S7 2.79 7 5v12.5c0 3.04 2.46 5.5 5.5 5.5s5.5-2.46 5.5-5.5V6h-1.5z",
    calendarToday:
      "M20 3h-1V1h-2v2H7V1H5v2H4c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2zm0 18H4V8h16v13z",
    call: "M6.62 10.79c1.44 2.83 3.76 5.14 6.59 6.59l2.2-2.2c.27-.27.67-.36 1.02-.24 1.12.37 2.33.57 3.57.57.55 0 1 .45 1 1V20c0 .55-.45 1-1 1-9.39 0-17-7.61-17-17 0-.55.45-1 1-1h3.5c.55 0 1 .45 1 1 0 1.25.2 2.45.57 3.57.11.35.03.74-.25 1.02l-2.2 2.2z",
    camera:
      "M9 2L7.17 4H4c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V6c0-1.1-.9-2-2-2h-3.17L15 2H9zm3 15c-2.76 0-5-2.24-5-5s2.24-5 5-5 5 2.24 5 5-2.24 5-5 5zm0-8.2c-1.77 0-3.2 1.43-3.2 3.2s1.43 3.2 3.2 3.2 3.2-1.43 3.2-3.2-1.43-3.2-3.2-3.2z",
    check: "M9 16.17L4.83 12l-1.42 1.41L9 19 21 7l-1.41-1.41z",
    close: "M19 6.41L17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z",
    delete: "M6 19c0 1.1.9 2 2 2h8c1.1 0 2-.9 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z",
    download: "M19 9h-4V3H9v6H5l7 7 7-7zM5 18v2h14v-2H5z",
    edit: "M3 17.25V21h3.75L17.81 9.94l-3.75-3.75L3 17.25zM20.71 7.04c.39-.39.39-1.02 0-1.41l-2.34-2.34c-.39-.39-1.02-.39-1.41 0l-1.83 1.83 3.75 3.75 1.83-1.83z",
    event:
      "M17 12h-5v5h5v-5zM16 1v2H8V1H6v2H5c-1.11 0-1.99.9-1.99 2L3 19c0 1.1.89 2 2 2h14c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2h-1V1h-2zm3 18H5V8h14v11z",
    error: "M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm1 15h-2v-2h2v2zm0-4h-2V7h2v6z",
    fastForward: "M4 18l8.5-6L4 6v12zm9-12v12l8.5-6L13 6z",
    favorite:
      "M12 21.35l-1.45-1.32C5.4 15.36 2 12.28 2 8.5 2 5.42 4.42 3 7.5 3c1.74 0 3.41.81 4.5 2.09C13.09 3.81 14.76 3 16.5 3 19.58 3 22 5.42 22 8.5c0 3.78-3.4 6.86-8.55 11.54L12 21.35z",
    favoriteOff:
      "M16.5 3c-1.74 0-3.41.81-4.5 2.09C10.91 3.81 9.24 3 7.5 3 4.42 3 2 5.42 2 8.5c0 3.78 3.4 6.86 8.55 11.54L12 21.35l1.45-1.32C18.6 15.36 22 12.28 22 8.5 22 5.42 19.58 3 16.5 3zm-4.4 15.55l-.1.1-.1-.1C7.14 14.24 4 11.39 4 8.5 4 6.5 5.5 5 7.5 5c1.54 0 3.04.99 3.57 2.36h1.87C13.46 5.99 14.96 5 16.5 5c2 0 3.5 1.5 3.5 3.5 0 2.89-3.14 5.74-7.9 10.05z",
    folder: "M10 4H4c-1.1 0-1.99.9-1.99 2L2 18c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z",
    help: "M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm1 17h-2v-2h2v2zm2.07-7.75l-.9.92C13.45 12.9 13 13.5 13 15h-2v-.5c0-1.1.45-2.1 1.17-2.83l1.24-1.26c.37-.36.59-.86.59-1.41 0-1.1-.9-2-2-2s-2 .9-2 2H8c0-2.21 1.79-4 4-4s4 1.79 4 4c0 .88-.36 1.68-.93 2.25z",
    home: "M10 20v-6h4v6h5v-8h3L12 3 2 12h3v8z",
    info: "M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm1 15h-2v-6h2v6zm0-8h-2V7h2v2z",
    locationOn:
      "M12 2C8.13 2 5 5.13 5 9c0 5.25 7 13 7 13s7-7.75 7-13c0-3.87-3.13-7-7-7zm0 9.5c-1.38 0-2.5-1.12-2.5-2.5s1.12-2.5 2.5-2.5 2.5 1.12 2.5 2.5-1.12 2.5-2.5 2.5z",
    lock: "M18 8h-1V6c0-2.76-2.24-5-5-5S7 3.24 7 6v2H6c-1.1 0-2 .9-2 2v10c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V10c0-1.1-.9-2-2-2zm-6 9c-1.1 0-2-.9-2-2s.9-2 2-2 2 .9 2 2-.9 2-2 2zm3.1-9H8.9V6c0-1.71 1.39-3.1 3.1-3.1 1.71 0 3.1 1.39 3.1 3.1v2z",
    lockOpen:
      "M12 17c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm6-9h-1V6c0-2.76-2.24-5-5-5S7 3.24 7 6h1.9c0-1.71 1.39-3.1 3.1-3.1 1.71 0 3.1 1.39 3.1 3.1v2H6c-1.1 0-2 .9-2 2v10c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V10c0-1.1-.9-2-2-2zm0 12H6V10h12v10z",
    mail: "M20 4H4c-1.1 0-1.99.9-1.99 2L2 18c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V6c0-1.1-.9-2-2-2zm0 4l-8 5-8-5V6l8 5 8-5v2z",
    menu: "M3 18h18v-2H3v2zm0-5h18v-2H3v2zm0-7v2h18V6H3z",
    moreVert:
      "M12 8c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm0 2c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm0 6c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z",
    moreHoriz:
      "M6 10c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm12 0c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm-6 0c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z",
    notificationsOff:
      "M20 18.69L7.84 6.14 5.27 3.49 4 4.76l2.8 2.8v.01c-.52.99-.8 2.16-.8 3.42v5l-2 2v1h13.73l2 2L21 19.72l-1-1.03zM12 22c1.11 0 2-.89 2-2h-4c0 1.11.89 2 2 2zm6-7.32V11c0-3.08-1.64-5.64-4.5-6.32V4c0-.83-.67-1.5-1.5-1.5s-1.5.67-1.5 1.5v.68c-.15.03-.29.08-.42.12-.1.03-.2.07-.3.11h-.01c-.01 0-.01 0-.02.01-.23.09-.46.2-.68.31 0 0-.01 0-.01.01L18 14.68z",
    notifications:
      "M12 22c1.1 0 2-.9 2-2h-4c0 1.1.89 2 2 2zm6-6v-5c0-3.07-1.64-5.64-4.5-6.32V4c0-.83-.67-1.5-1.5-1.5s-1.5.67-1.5 1.5v.68C7.63 5.36 6 7.92 6 11v5l-2 2v1h16v-1l-2-2z",
    pause: "M6 19h4V5H6v14zm8-14v14h4V5h-4z",
    payment:
      "M20 4H4c-1.11 0-1.99.89-1.99 2L2 18c0 1.11.89 2 2 2h16c1.11 0 2-.89 2-2V6c0-1.11-.89-2-2-2zm0 14H4v-6h16v6zm0-10H4V6h16v2z",
    person: "M12 12c2.21 0 4-1.79 4-4s-1.79-4-4-4-4 1.79-4 4 1.79 4 4 4zm0 2c-2.67 0-8 1.34-8 4v2h16v-2c0-2.66-5.33-4-8-4z",
    phone:
      "M6.62 10.79c1.44 2.83 3.76 5.14 6.59 6.59l2.2-2.2c.27-.27.67-.36 1.02-.24 1.12.37 2.33.57 3.57.57.55 0 1 .45 1 1V20c0 .55-.45 1-1 1-9.39 0-17-7.61-17-17 0-.55.45-1 1-1h3.5c.55 0 1 .45 1 1 0 1.25.2 2.45.57 3.57.11.35.03.74-.25 1.02l-2.2 2.2z",
    photo: "M21 19V5c0-1.1-.9-2-2-2H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2zM8.5 13.5l2.5 3.01L14.5 12l4.5 6H5l3.5-4.5z",
    play: "M8 5v14l11-7z",
    print:
      "M19 8H5c-1.66 0-3 1.34-3 3v6h4v4h12v-4h4v-6c0-1.66-1.34-3-3-3zm-3 11H8v-5h8v5zm3-7c-.55 0-1-.45-1-1s.45-1 1-1 1 .45 1 1-.45 1-1 1zm-1-9H6v4h12V3z",
    refresh:
      "M17.65 6.35C16.2 4.9 14.21 4 12 4c-4.42 0-7.99 3.58-7.99 8s3.57 8 7.99 8c3.73 0 6.84-2.55 7.73-6h-2.08c-.82 2.33-3.04 4-5.65 4-3.31 0-6-2.69-6-6s2.69-6 6-6c1.66 0 3.14.69 4.22 1.78L13 11h7V4l-2.35 2.35z",
    rewind: "M11 18V6l-8.5 6 8.5 6zm.5-6l8.5 6V6l-8.5 6z",
    search:
      "M15.5 14h-.79l-.28-.27C15.41 12.59 16 11.11 16 9.5 16 5.91 13.09 3 9.5 3S3 5.91 3 9.5 5.91 16 9.5 16c1.61 0 3.09-.59 4.23-1.57l.27.28v.79l5 4.99L20.49 19l-4.99-5zm-6 0C7.01 14 5 11.99 5 9.5S7.01 5 9.5 5 14 7.01 14 9.5 11.99 14 9.5 14z",
    send: "M2.01 21L23 12 2.01 3 2 10l15 2-15 2z",
    settings:
      "M19.14 12.94c.04-.3.06-.61.06-.94 0-.32-.02-.64-.07-.94l2.03-1.58c.18-.14.23-.41.12-.61l-1.92-3.32c-.12-.22-.37-.29-.59-.22l-2.39.96c-.5-.38-1.03-.7-1.62-.94l-.36-2.54c-.04-.24-.24-.41-.48-.41h-3.84c-.24 0-.43.17-.47.41l-.36 2.54c-.59.24-1.13.57-1.62.94l-2.39-.96c-.22-.08-.47 0-.59.22L2.74 8.87c-.12.21-.08.47.12.61l2.03 1.58c-.05.3-.09.63-.09.94s.02.64.07.94l-2.03 1.58c-.18.14-.23.41-.12.61l1.92 3.32c.12.22.37.29.59.22l2.39-.96c.5.38 1.03.7 1.62.94l.36 2.54c.05.24.24.41.48.41h3.84c.24 0 .44-.17.47-.41l.36-2.54c.59-.24 1.13-.56 1.62-.94l2.39.96c.22.08.47 0 .59-.22l1.92-3.32c.12-.22.07-.47-.12-.61l-2.01-1.58zM12 15.6c-1.98 0-3.6-1.62-3.6-3.6s1.62-3.6 3.6-3.6 3.6 1.62 3.6 3.6-1.62 3.6-3.6 3.6z",
    share:
      "M18 16.08c-.76 0-1.44.3-1.96.77L8.91 12.7c.05-.23.09-.46.09-.7s-.04-.47-.09-.7l7.05-4.11c.54.5 1.25.81 2.04.81 1.66 0 3-1.34 3-3s-1.34-3-3-3-3 1.34-3 3c0 .24.04.47.09.7L8.04 9.81C7.5 9.31 6.79 9 6 9c-1.66 0-3 1.34-3 3s1.34 3 3 3c.79 0 1.5-.31 2.04-.81l7.12 4.16c-.05.21-.08.43-.08.65 0 1.61 1.31 2.92 2.92 2.92 1.61 0 2.92-1.31 2.92-2.92s-1.31-2.92-2.92-2.92z",
    shoppingCart:
      "M7 18c-1.1 0-1.99.9-1.99 2S5.9 22 7 22s2-.9 2-2-.9-2-2-2zM1 2v2h2l3.6 7.59-1.35 2.45c-.16.28-.25.61-.25.96 0 1.1.9 2 2 2h12v-2H7.42c-.14 0-.25-.11-.25-.25l.03-.12.9-1.63h7.45c.75 0 1.41-.41 1.75-1.03l3.58-6.49c.08-.14.12-.31.12-.48 0-.55-.45-1-1-1H5.21l-.94-2H1zm16 16c-1.1 0-1.99.9-1.99 2s.89 2 1.99 2 2-.9 2-2-.9-2-2-2z",
    skipNext: "M6 18l8.5-6L6 6v12zM16 6v12h2V6h-2z",
    skipPrevious: "M6 6h2v12H6zm3.5 6l8.5 6V6z",
    star: "M12 17.27L18.18 21l-1.64-7.03L22 9.24l-7.19-.61L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21z",
    starHalf:
      "M22 9.24l-7.19-.62L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21 12 17.27 18.18 21l-1.63-7.03L22 9.24zM12 15.4V6.1l1.71 4.04 4.38.38-3.32 2.88 1 4.28L12 15.4z",
    starOff:
      "M22 9.24l-7.19-.62L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21 12 17.27 18.18 21l-1.63-7.03L22 9.24zM12 15.4l-3.76 2.27 1-4.28-3.32-2.88 4.38-.38L12 6.1l1.71 4.04 4.38.38-3.32 2.88 1 4.28L12 15.4z",
    stop: "M6 6h12v12H6z",
    upload: "M9 16h6v-6h4l-7-7-7 7h4zm-4 2h14v2H5z",
    visibility:
      "M12 4.5C7 4.5 2.73 7.61 1 12c1.73 4.39 6 7.5 11 7.5s9.27-3.11 11-7.5c-1.73-4.39-6-7.5-11-7.5zM12 17c-2.76 0-5-2.24-5-5s2.24-5 5-5 5 2.24 5 5-2.24 5-5 5zm0-8c-1.66 0-3 1.34-3 3s1.34 3 3 3 3-1.34 3-3-1.34-3-3-3z",
    visibilityOff:
      "M12 7c2.76 0 5 2.24 5 5 0 .65-.13 1.26-.36 1.83l2.92 2.92c1.51-1.26 2.7-2.89 3.43-4.75-1.73-4.39-6-7.5-11-7.5-1.4 0-2.74.25-3.98.7l2.16 2.16C10.74 7.13 11.35 7 12 7zM2 4.27l2.28 2.28.46.46C3.08 8.3 1.78 10.02 1 12c1.73 4.39 6 7.5 11 7.5 1.55 0 3.03-.3 4.38-.84l.42.42L19.73 22 21 20.73 3.27 3 2 4.27zM7.53 9.8l1.55 1.55c-.05.21-.08.43-.08.65 0 1.66 1.34 3 3 3 .22 0 .44-.03.65-.08l1.55 1.55c-.67.33-1.41.53-2.2.53-2.76 0-5-2.24-5-5 0-.79.2-1.53.53-2.2zm4.31-.78l3.15 3.15.02-.16c0-1.66-1.34-3-3-3l-.17.01z",
    volumeDown: "M18.5 12c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM5 9v6h4l5 5V4L9 9H5z",
    volumeMute: "M7 9v6h4l5 5V4l-5 5H7z",
    volumeOff:
      "M16.5 12c0-1.77-1.02-3.29-2.5-4.03v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 0c0 .94-.2 1.82-.54 2.64l1.51 1.51C20.63 14.91 21 13.5 21 12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71zM4.27 3L3 4.27 7.73 9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06c1.38-.31 2.63-.95 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4L9.91 6.09 12 8.18V4z",
    volumeUp:
      "M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z",
    warning: "M1 21h22L12 2 1 21zm12-3h-2v-2h2v2zm0-4h-2v-4h2v4z",
  };

  const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
  const pick = (value, allowed, fallback) => (allowed.includes(value) ? value : fallback);

  /** The value at a JSON Pointer in the data model, or undefined. */
  function lookup(model, path) {
    if (typeof path !== "string" || (path !== "" && path[0] !== "/")) return undefined;
    if (path === "") return model;
    let at = model;
    for (const raw of path.slice(1).split("/")) {
      const key = raw.replace(/~1/g, "/").replace(/~0/g, "~");
      if (at === null || typeof at !== "object" || !own(at, key)) return undefined;
      at = at[key];
    }
    return at;
  }

  /** A DynamicString as text: a literal, or the bound value (numbers and
   *  booleans as text; anything else as nothing). */
  function text(value, model) {
    if (typeof value === "string") return value;
    if (value && typeof value === "object" && typeof value["@path"] === "string") {
      const v = lookup(model, value["@path"]);
      if (typeof v === "string") return v;
      if (typeof v === "number" || typeof v === "boolean") return String(v);
    }
    return "";
  }

  /** Appends `line` to `parent` with **strong** and *emphasis* (or _x_) as
   *  elements; everything else is text. */
  function inline(parent, line) {
    const parts = line.split(/(\*\*[^*\n]+\*\*|__[^_\n]+__|\*[^*\n]+\*|_[^_\n]+_)/);
    for (const part of parts) {
      if (!part) continue;
      const strong = /^(\*\*|__)(.+)\1$/.exec(part);
      const em = !strong && /^(\*|_)(.+)\1$/.exec(part);
      if (strong || em) {
        const el = document.createElement(strong ? "strong" : "em");
        el.textContent = (strong || em)[2];
        parent.appendChild(el);
      } else {
        parent.appendChild(document.createTextNode(part));
      }
    }
  }

  /** A Text's element: `#` to `#####` on the first line set a heading. */
  function markdown(source, variant) {
    const el = document.createElement("div");
    el.className = "a2ui-text";
    let body = source;
    const heading = /^(#{1,5})[ \t]+([^\n]*)(?:\n|$)/.exec(source);
    if (heading) {
      const level = heading[1].length;
      el.classList.add(`a2ui-h${level}`);
      el.setAttribute("role", "heading");
      el.setAttribute("aria-level", String(level));
      const rest = source.slice(heading[0].length);
      body = rest ? `${heading[2]}\n${rest}` : heading[2];
    } else {
      el.classList.add(variant === "caption" ? "a2ui-caption" : "a2ui-body");
    }
    body.split("\n").forEach((line, i) => {
      if (i > 0) el.appendChild(document.createTextNode("\n"));
      inline(el, line);
    });
    return el;
  }

  function https(url) {
    try {
      return new URL(url).protocol === "https:";
    } catch (_) {
      return false;
    }
  }

  /** "1:02:03" or "2:03". */
  function clock(ms) {
    const s = Math.max(0, Math.floor(ms / 1000));
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const sec = String(s % 60).padStart(2, "0");
    return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
  }

  /**
   * Draws a surface snapshot ({surfaceId, catalogId, components, dataModel})
   * and returns {element, timers, buttons}. `onAction(componentId, button)` is
   * called on a click. Only catalog components are drawn; anything else, a
   * missing child, a cycle or a button inside a button draws nothing there.
   */
  function render(surface, options) {
    const opts = options || {};
    const model = surface.dataModel && typeof surface.dataModel === "object" ? surface.dataModel : {};
    const byId = new Map();
    for (const c of Array.isArray(surface.components) ? surface.components : []) {
      if (c && typeof c.id === "string" && typeof c.component === "string") byId.set(c.id, c);
    }
    const timers = [];
    const buttons = [];
    const drawing = new Set();

    function draw(id, depth, inButton) {
      const c = byId.get(id);
      if (!c || drawing.has(id) || depth > MAX_DEPTH) return null;
      drawing.add(id);
      try {
        const el = component(c, depth, inButton);
        if (!el) return null;
        el.dataset.a2uiId = c.id;
        if (typeof c.weight === "number" && c.weight > 0) el.style.flex = `${c.weight} 1 0`;
        const label = c.accessibility && text(c.accessibility.label, model);
        if (label) el.setAttribute("aria-label", label);
        return el;
      } finally {
        drawing.delete(id);
      }
    }

    function children(el, ids, depth, inButton) {
      for (const id of Array.isArray(ids) ? ids : []) {
        const child = typeof id === "string" && draw(id, depth + 1, inButton);
        if (child) el.appendChild(child);
      }
      return el;
    }

    function box(kind, c) {
      const el = document.createElement("div");
      el.className = `a2ui-${kind}`;
      return el;
    }

    function component(c, depth, inButton) {
      switch (c.component) {
        case "Text":
          return markdown(text(c.text, model), c.variant);
        case "Image": {
          const url = text(c.url, model);
          const img = document.createElement("img");
          img.className = `a2ui-image a2ui-${c.variant === "icon" ? "icon-image" : pick(c.variant, ["avatar", "smallFeature", "mediumFeature", "largeFeature", "header"], "mediumFeature")}`;
          img.classList.add(`a2ui-fit-${pick(c.fit, ["contain", "cover", "fill", "none", "scaleDown"], "fill")}`);
          img.alt = text(c.description, model);
          img.referrerPolicy = "no-referrer";
          img.decoding = "async";
          img.addEventListener("error", () => img.classList.add("a2ui-failed"));
          if (https(url)) img.src = url;
          else img.classList.add("a2ui-failed");
          return img;
        }
        case "Icon": {
          const path = typeof c.name === "string" && own(ICONS, c.name) ? ICONS[c.name] : null;
          if (!path) return null;
          const svg = document.createElementNS(SVG, "svg");
          svg.setAttribute("viewBox", "0 0 24 24");
          svg.setAttribute("class", "a2ui-icon");
          svg.setAttribute("aria-hidden", "true");
          const p = document.createElementNS(SVG, "path");
          p.setAttribute("d", path);
          svg.appendChild(p);
          return svg;
        }
        case "Row":
        case "Column": {
          const el = box(c.component.toLowerCase(), c);
          el.classList.add(`a2ui-justify-${pick(c.justify, ["start", "center", "end", "spaceBetween", "spaceAround", "spaceEvenly", "stretch"], "start")}`);
          const align = pick(c.align, ["start", "center", "end", "stretch"], c.component === "Row" ? "center" : "stretch");
          el.classList.add(`a2ui-align-${align}`);
          return children(el, c.children, depth, inButton);
        }
        case "List": {
          const el = box("list", c);
          el.setAttribute("role", "list");
          if (c.direction === "horizontal") el.classList.add("a2ui-horizontal");
          el.classList.add(`a2ui-align-${pick(c.align, ["start", "center", "end", "stretch"], "stretch")}`);
          children(el, c.children, depth, inButton);
          for (const item of el.children) item.setAttribute("role", "listitem");
          return el;
        }
        case "Card":
          return children(box("card", c), [c.child], depth, inButton);
        case "Divider": {
          const el = box("divider", c);
          el.setAttribute("role", "separator");
          if (c.axis === "vertical") el.classList.add("a2ui-vertical");
          return el;
        }
        case "Timer": {
          if (surface.catalogId !== TV_CATALOG) return null;
          const el = box("timer", c);
          const label = text(c.label, model);
          if (label) {
            const l = document.createElement("div");
            l.className = "a2ui-timer-label";
            l.textContent = label;
            el.appendChild(l);
          }
          const time = document.createElement("div");
          time.className = "a2ui-timer-time";
          time.setAttribute("role", "timer");
          el.appendChild(time);
          const countdown = c.mode === "COUNTDOWN";
          const at = Date.parse(countdown ? c.endsAt : c.startedAt);
          if (Number.isNaN(at)) return null;
          let end = null;
          if (countdown && c.showEndTime === true) {
            end = document.createElement("div");
            end.className = "a2ui-timer-end";
            end.textContent = `Ends ${new Date(at).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}`;
            el.appendChild(end);
          }
          const done = text(c.doneText, model);
          const tick = (now) => {
            if (countdown && now >= at) {
              el.classList.add("a2ui-done");
              time.textContent = done || "0:00";
            } else {
              el.classList.remove("a2ui-done");
              time.textContent = clock(countdown ? at - now : now - at);
            }
          };
          tick(opts.now ? opts.now() : Date.now());
          timers.push(tick);
          return el;
        }
        case "Button": {
          if (inButton) return null;
          const button = document.createElement("button");
          button.type = "button";
          button.className = `a2ui-button a2ui-${pick(c.variant, ["default", "primary", "borderless"], "default")}`;
          children(button, [c.child], depth, true);
          button.addEventListener("click", (e) => {
            e.stopPropagation();
            if (!button.disabled && opts.onAction) opts.onAction(c.id, button);
          });
          buttons.push(button);
          return button;
        }
        default:
          return null;
      }
    }

    const element = document.createElement("div");
    element.className = "a2ui-surface";
    const root = draw("root", 0, false);
    if (root) element.appendChild(root);
    return { element, timers, buttons };
  }

  /**
   * The page's surface panel. `post(path, body)` sends to the worker and
   * resolves to its HTTP status; `show()` asks the window to come forward;
   * `now()` is the clock (Date.now by default). apply(snapshot) draws a
   * surface, or takes the panel away for null or an invisible surface.
   */
  function create(options) {
    const opts = options || {};
    const now = opts.now || (() => Date.now());
    const panel = document.createElement("section");
    panel.id = "a2ui";
    panel.hidden = true;
    panel.setAttribute("aria-label", "Droid surface");
    const bar = document.createElement("div");
    bar.className = "a2ui-bar";
    const dismiss = document.createElement("button");
    dismiss.type = "button";
    dismiss.className = "a2ui-dismiss";
    dismiss.setAttribute("aria-label", "Put away");
    dismiss.textContent = "×";
    bar.appendChild(dismiss);
    const body = document.createElement("div");
    body.className = "a2ui-body";
    panel.append(bar, body);
    panel.addEventListener("click", (e) => e.stopPropagation());
    (opts.parent || document.body).appendChild(panel);

    let current = null;
    let timers = [];
    let ticking = null;

    function stopTicking() {
      if (ticking !== null) clearInterval(ticking);
      ticking = null;
    }

    function close() {
      stopTicking();
      timers = [];
      body.replaceChildren();
      panel.hidden = true;
      document.body.classList.remove("a2ui-open");
    }

    dismiss.addEventListener("click", () => {
      if (!current) return;
      const id = current.surfaceId;
      close();
      if (opts.post) opts.post("/v1/surface/hide", { surfaceId: id });
    });

    function onAction(componentId, button) {
      if (!current || !opts.post) return;
      button.disabled = true;
      Promise.resolve(opts.post("/v1/surface/action", { surfaceId: current.surfaceId, componentId }))
        .catch(() => 0)
        .then((status) => {
          button.disabled = false;
          button.dataset.a2uiStatus = String(status || 0);
        });
    }

    function apply(snapshot) {
      const surface = snapshot && typeof snapshot === "object" && typeof snapshot.surfaceId === "string" ? snapshot : null;
      const fresh = surface && (!current || current.surfaceId !== surface.surfaceId || surface.sequence < current.sequence);
      current = surface;
      if (!surface || surface.visible === false) {
        close();
        return;
      }
      const drawn = render(surface, { onAction, now });
      stopTicking();
      timers = drawn.timers;
      body.replaceChildren(drawn.element);
      panel.hidden = false;
      document.body.classList.add("a2ui-open");
      if (timers.length) ticking = setInterval(() => timers.forEach((t) => t(now())), 1000);
      if (fresh && opts.show) opts.show();
    }

    return { apply, panel, tick: () => timers.forEach((t) => t(now())) };
  }

  window.DroidA2ui = { create, render, markdown, icons: Object.keys(ICONS) };

  // The page: the worker's surface stream, with the page's token.
  const token = new URLSearchParams(location.search).get("t");
  if (!token) return;
  const url = (path) => `${path}?t=${encodeURIComponent(token)}`;
  const start = () => {
    const panel = create({
      post: (path, payload) =>
        fetch(url(path), { method: "POST", body: JSON.stringify(payload) }).then(
          (r) => r.status,
          () => 0,
        ),
      show: () => window.ipc?.postMessage("show"),
    });
    const events = new EventSource(url("/v1/surface/events"));
    events.onmessage = (e) => {
      let surface = null;
      try {
        surface = JSON.parse(e.data);
      } catch (_) {
        return;
      }
      panel.apply(surface);
    };
  };
  if (document.body) start();
  else document.addEventListener("DOMContentLoaded", start);
})();
