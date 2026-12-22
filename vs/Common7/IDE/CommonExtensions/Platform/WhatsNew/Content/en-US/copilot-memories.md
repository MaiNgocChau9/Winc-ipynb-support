---
devComUrl: https://developercommunity.visualstudio.com/t/CoPilot-desperately-needs-a-persistent-m/10919746#T-ND10921064
thumbnailImage: ../media/17.14_memories.png
area: GitHub Copilot
featureId: memories
description: Make Copilot truly project-aware by teaching it your team's coding standards and best practices - creating consistency that lasts across sessions!
title: Copilot memories
specURL: https://microsoft.sharepoint.com/:w:/r/sites/3d315a4c-3d70-4177-b1ef-2196f8723ff4/_layouts/15/Doc.aspx?sourcedoc=%7B61947BD0-4FEB-4182-8E00-E74BD9F3C4E2%7D&file=VS%20Copilot%20Persistent%20Context%20and%20Memories%20Spec.docx&action=default&mobileredirect=true&share=IQHQe5Rh60-CQY4A50vZ88TiAZj-Ae0TdNYmixNk4rm1nyI

---


For Copilot to work effectively for your unique team and repository, it needs to learn about your project and team best practices. Copilot memories enable Copilot to understand and apply your project's specific coding standards, making it project-aware and consistent across sessions.

![Screenshot of the preference detected nudge that allows you to save memories to your project files](../media/17.14_memories.png)

### How Copilot memories work

Memories use intelligent detection to understand your team's preferences as you prompt in the chat. That means, as you prompt how you normally would, Copilot is looking for instances where you correct its behavior, explicitly indicate a standard, or ask it to remember something. When detected, you'll see a confirmation nudge to save the preference. Copilot will then categorize the preference into one of three files:

- `.editorconfig` for coding standards
- `CONTRIBUTING.md` for best practices, guidelines, architectural standards, etc.
- and `README.md` for high level project information

So, as you prompt, you're not only teaching Copilot how to respond better to you in the future, but you're also helping out your team by documenting your development best practices, and augmenting their future Copilot responses as well!

### Want to try this out?
Activate GitHub Copilot Free and unlock this AI feature, plus many more.
No trial. No credit card. Just your GitHub account. [Get Copilot Free](https://github.com/settings/copilot).
