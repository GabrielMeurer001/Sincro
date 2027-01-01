const actions = document.querySelector("#actions");
const launch = document.querySelector("#open");
const manual = document.querySelector("#manual");
const statusText = document.querySelector("#status");

function showInvite() {
  const match = /^#SINCRO([12]):([a-zA-Z0-9_-]{1,2048})$/.exec(location.hash);
  actions.hidden = !match;
  document.querySelector("#missing").hidden = !!match;
  manual.hidden = true;
  manual.value = "";
  launch.removeAttribute("href");
  if (!match) return;
  const route = match[1] === "2" ? "internet" : "entrar";
  launch.href = "sincro://" + route + "/" + match[2];
  manual.value = match[0].slice(1);
  statusText.textContent = "Se o aplicativo não abrir, ative os links em Configurações → Perfil ou copie o código e cole em Entrar com convite.";
}

document.querySelector("#copy").onclick = async () => {
  try {
    await navigator.clipboard.writeText(manual.value);
    statusText.textContent = "Código copiado. No Sincro, escolha Entrar com convite e cole o código.";
  } catch {
    manual.hidden = false;
    manual.select();
    statusText.textContent = "Copie o código selecionado e cole em Entrar com convite.";
  }
};
window.addEventListener("hashchange", showInvite);
showInvite();
