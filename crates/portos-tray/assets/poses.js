// Each agent's resting pose on its slide of the setup page (setup.js), by
// agent id: how it stands while it is shown, besides the clicks' gestures.
//
// A VRM agent's pose is a looping emote for the VRM runtime (Echo's emote
// format 1, as the droid's gestures in crates/portos-agent/src/gestures.rs):
// `bones` are rotations in degrees, [x, y, z], on three-vrm's normalized
// humanoid bones (zero is the T-pose; the arms hang at `leftUpperArm` z -75
// and `rightUpperArm` z +75; the left side mirrors the right with y and z
// negated). `hands` are the runtime's hand shapes and `expressions` its
// expressions. The bones it leaves out keep the runtime's own idle
// (breathing, a sway); `drift` moves the pose's own bones a little and back
// every `period` ms, so the pose breathes too. With reduced motion it holds
// still (setup.js).
//
// Keep the hands and elbows within the slide: its box is about one torso
// wide, and its sides fade (setup.html).
//
// A character pack's pose is the droid state it rests in (`state`, through
// its manifest's `states`), instead of idle.
"use strict";
window.portosPoses = {
  // Sharp and a little mischievous: she watches, head cocked, as she
  // listens.
  claudia: { state: "listening" },
  // Quick and precise: arms crossed, fists tucked, chin up.
  vita: {
    pose: "arms_crossed",
    period: 5600,
    bones: {
      rightUpperArm: [-20, 60, 75],
      rightLowerArm: [0, 85, 0],
      rightHand: [0, 35, 0],
      leftUpperArm: [-24, -60, -75],
      leftLowerArm: [0, -80, 0],
      leftHand: [0, -35, 0],
      neck: [-4, 0, 0],
    },
    hands: { left: "fist", right: "fist" },
    expressions: { happy: 0.15 },
    drift: { rightUpperArm: [-1, 0, -1], leftUpperArm: [-1, 0, 1], neck: [1, 2, 1] },
  },
  // Cheerful and curious: a peace sign by her face, head tilted to it, the
  // other hand behind her back.
  shibu: {
    pose: "peace_sign",
    period: 4800,
    bones: {
      rightUpperArm: [0, 62, 52],
      rightLowerArm: [-88, 145, 0],
      rightHand: [85, 0, 15],
      leftUpperArm: [10, -140, -80],
      leftLowerArm: [0, -40, 0],
      leftHand: [0, 0, -30],
      neck: [0, 0, 8],
    },
    hands: { left: "relaxed", right: "peace" },
    expressions: { happy: 0.45 },
    drift: { rightUpperArm: [0, 0, -2], rightHand: [0, 0, 6], neck: [0, 0, 2] },
  },
  // Calm and steady: hands clasped behind her back, head tilted.
  shino: {
    pose: "hands_behind",
    period: 6400,
    bones: {
      rightUpperArm: [10, 140, 80],
      rightLowerArm: [0, 40, 0],
      rightHand: [0, 0, 30],
      leftUpperArm: [10, -140, -80],
      leftLowerArm: [0, -40, 0],
      leftHand: [0, 0, -30],
      neck: [4, 0, -7],
    },
    hands: { left: "relaxed", right: "relaxed" },
    expressions: { relaxed: 0.3 },
    drift: { neck: [1, 0, -2], rightUpperArm: [1, 0, 0], leftUpperArm: [1, 0, 0] },
  },
};
