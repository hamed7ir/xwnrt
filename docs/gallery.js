const slides = [
  ["surface-2", "Start on Surface 2", "Windows 10 ARM32 Build 15035 with WinRT app live tiles."],
  ["start-emerald", "Fullscreen Start", "App icon colors, glass tile faces and live system tiles."],
  ["start-poppies", "Poppies art style", "An alternate Start background with the same tile layout."],
  ["personalize", "Start personalization", "Choose artwork, background color and accent independently."],
  ["charms", "Charms", "Search, Share, Start, Devices and Settings from the right edge."],
  ["app-switcher", "AppSwitcher", "Switch windows or virtual desktops from the left edge."],
  ["start-settings", "Settings charm", "Open Start preferences, personalization and tile switches."],
  ["networks", "Wi-Fi charm", "View available networks alongside Explorer and Settings."],
  ["desktop-suite", "Desktop suite", "Task Manager, Explorer and the custom file picker on the desktop."],
  ["context-menu", "Desktop context menu", "Modern desktop actions include Disk usage and icon layout."],
  ["picker", "File picker", "The optional picker includes a Windows dialog button."]
];

const gallery = document.querySelector("#screenshots");
const shot = document.querySelector("#shot");
const fullSize = document.querySelector("#full-size");
const title = document.querySelector("#shot-title");
const detail = document.querySelector("#shot-detail");
const counter = document.querySelector("#counter");
const thumbnails = document.querySelector("#thumbnails");
let current = 0;

const imagePath = name => "branding/gallery/" + name + ".webp";

const buttons = slides.map(([file, label], index) => {
  const button = document.createElement("button");
  const image = document.createElement("img");
  button.type = "button";
  button.className = "thumbnail";
  button.setAttribute("aria-label", label);
  image.src = imagePath(file);
  image.alt = "";
  image.loading = "lazy";
  button.append(image);
  button.addEventListener("click", () => select(index));
  thumbnails.append(button);
  return button;
});

function select(index) {
  current = (index + slides.length) % slides.length;
  const [file, label, description] = slides[current];
  shot.src = imagePath(file);
  shot.alt = label + ". " + description;
  fullSize.href = shot.src;
  fullSize.setAttribute("aria-label", "Open full-size image of " + label);
  title.textContent = label;
  detail.textContent = description;
  counter.textContent = (current + 1) + " / " + slides.length;
  for (const [i, button] of buttons.entries()) {
    if (i === current) button.setAttribute("aria-current", "true");
    else button.removeAttribute("aria-current");
  }
  const button = buttons[current];
  const left = button.offsetLeft - thumbnails.offsetLeft;
  if (left < thumbnails.scrollLeft) thumbnails.scrollLeft = left;
  else if (left + button.offsetWidth > thumbnails.scrollLeft + thumbnails.clientWidth) {
    thumbnails.scrollLeft = left + button.offsetWidth - thumbnails.clientWidth;
  }
}

document.querySelector("#previous").addEventListener("click", () => select(current - 1));
document.querySelector("#next").addEventListener("click", () => select(current + 1));
gallery.addEventListener("keydown", event => {
  if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
  event.preventDefault();
  select(current + (event.key === "ArrowRight" ? 1 : -1));
  if (event.target.classList.contains("thumbnail")) buttons[current].focus();
});
select(0);
