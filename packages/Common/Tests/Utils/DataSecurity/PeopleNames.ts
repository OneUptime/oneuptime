/*
 * PEOPLE'S NAMES, GIVEN AND FAMILY, IN MANY LANGUAGES (#11098).
 *
 * What CodeWords.test.ts holds the vocabulary of code's words to: a
 * template read from one record keeps only that vocabulary's words, so
 * none of these may be kept as a template writes a name - capitalized, or
 * in capitals - and only the vocabulary's NAME_LIKE_WORDS may be kept in
 * lower case. The most common names of the countries OneUptime's customers
 * log in, written in the Latin alphabet as their people write them in
 * ASCII. No person: the commonest names are everyone's.
 */

export const GIVEN_NAMES: ReadonlyArray<string> = [
  // English.
  "Aaron Abigail Ada Adam Adrian Alan Albert Alex Alexander Alexandra",
  "Alice Alison Amanda Amber Amelia Amy Andrew Angela Anna Anne Anthony",
  "April Arthur Ashley Audrey August Austin Barbara Ben Benjamin Beth",
  "Betty Beverly Bill Billy Bob Bobby Bonnie Brad Bradley Brandon Brenda",
  "Brian Brittany Bruce Bryan Caleb Cameron Carl Carol Caroline Carolyn",
  "Carter Cassandra Catherine Charles Charlie Charlotte Chase Chloe Chris",
  "Christian Christina Christine Christopher Cindy Claire Clara Colin",
  "Connor Craig Crystal Cynthia Daisy Dale Daniel Danielle Danny Daphne",
  "David Dawn Dean Deborah Debra Dennis Derek Diana Diane Donald Donna",
  "Doris Dorothy Douglas Dylan Earl Edward Eleanor Elijah Elizabeth Ella",
  "Ellen Emily Emma Eric Erica Ethan Eugene Eva Evelyn Faith Frances Frank",
  "Fred Gabriel Gail Gary Gavin George Gerald Gloria Grace Grant Greg",
  "Gregory Hannah Harold Harper Harry Hazel Heather Helen Henry Holly Hope",
  "Howard Hunter Ian Iris Isaac Isabella Ivy Jack Jackson Jacob Jade James",
  "Jamie Jane Janet Janice Jason Jean Jeffrey Jennifer Jeremy Jerry Jesse",
  "Jessica Jill Jim Joan Joe John Johnny Jonathan Jordan Joseph Josh",
  "Joshua Joy Joyce Judith Judy Julia Julie June Justin Karen Kate",
  "Katherine Kathleen Kathryn Katie Keith Kelly Ken Kenneth Kevin Kim",
  "Kimberly Kyle Larry Laura Lauren Lawrence Leah Lee Leo Leon Liam Lily",
  "Linda Lisa Logan Lori Louis Louise Lucas Lucy Luke Lynn Madison Mark",
  "Martha Martin Mary Mason Matthew Max Megan Melanie Melissa Michael",
  "Michelle Mike Mila Miles Molly Nancy Natalie Nathan Nicholas Nicole",
  "Noah Norma Olivia Oliver Oscar Owen Pamela Patricia Patrick Paul Paula",
  "Pearl Peggy Penny Peter Philip Phyllis Rachel Ralph Randy Ray Raymond",
  "Rebecca Reed Richard Riley Rita Rob Robert Robin Roger Ronald Rose Ross",
  "Roy Ruby Russell Ruth Ryan Sally Samantha Samuel Sandra Sara Sarah",
  "Scott Sean Sharon Shawn Shirley Sky Sophia Sophie Stacy Stanley",
  "Stephanie Stephen Steve Steven Summer Susan Taylor Teresa Terry Theresa",
  "Thomas Tiffany Timothy Tina Todd Tom Tony Tracy Travis Tyler Valerie",
  "Vanessa Victor Victoria Vincent Virginia Walter Wayne Wendy Will",
  "William Willow Winter Zachary Zoe",
  // Spanish and Portuguese.
  "Alejandro Ana Andres Antonio Beatriz Camila Carlos Carmen Catalina",
  "Diego Dolores Eduardo Elena Emilio Enrique Esperanza Fernando Francisco",
  "Gabriela Guadalupe Guillermo Isabel Javier Jesus Joao Jorge Jose Juan",
  "Juana Leticia Lucia Luis Manuel Marco Marcos Margarita Maria Mariana",
  "Mario Marta Mateo Miguel Natalia Pablo Paola Pedro Rafael Ramon Raul",
  "Ricardo Roberto Rodrigo Rosa Santiago Sergio Sofia Teresa Valentina",
  "Gonzalo Thiago Joaquim Goncalo",
  // French, Italian, German, Dutch, Nordic.
  "Alain Amelie Andre Antoine Aurelie Bernard Camille Celine Chantal",
  "Christophe Claude Elodie Etienne Francois Guillaume Helene Jacques",
  "Laurent Manon Marie Mathieu Michel Nathalie Nicolas Olivier Philippe",
  "Pierre Sylvie Thierry Valerie Yves Alessandro Andrea Antonella",
  "Chiara Davide Federica Francesca Giovanni Giulia Giuseppe Lorenzo Luca",
  "Marco Matteo Paolo Roberta Salvatore Simona Stefano Anke Birgit",
  "Dieter Franz Friedrich Fritz Gerhard Gunther Hans Heinz Helga Ingrid",
  "Jurgen Karl Klaus Lukas Manfred Markus Matthias Monika Petra Sabine",
  "Stefan Ursula Uwe Wolfgang Bram Daan Jeroen Joost Maarten Pieter Sanne",
  "Sem Femke Anders Astrid Bjorn Erik Freya Gunnar Ingrid Lars Magnus Nils",
  "Olaf Sigrid Sven Thor Ulrika",
  // Slavic, Greek, Turkish.
  "Aleksandr Anastasia Andrei Boris Dmitri Elena Igor Irina Ivan Katarina",
  "Lukasz Marek Natasha Nikolai Olga Pavel Piotr Sergei Svetlana Tatiana",
  "Vladimir Yuri Zofia Agnieszka Tomasz Wojciech Dimitris Eleni Georgios",
  "Konstantinos Maria Nikos Sofia Yannis Ahmet Ayse Elif Emre Fatma",
  "Hasan Huseyin Mehmet Mustafa Zeynep",
  // Arabic, Persian, Hebrew.
  "Abdullah Ahmad Ahmed Ali Amina Aisha Fatima Hamza Hassan Hussein Ibrahim",
  "Khadija Khalid Layla Mahmoud Mariam Mohamed Mohammed Muhammad Mustafa",
  "Nour Omar Rania Salma Samir Tariq Yasmin Youssef Zainab Zahra Dariush",
  "Farhad Leila Mina Navid Parisa Reza Shirin Avi Chaim David Eli Moshe",
  "Noa Rivka Shira Tamar Yael Yosef",
  // South Asian.
  "Aarav Aditi Aditya Amit Anil Anita Anjali Arjun Deepak Dev Divya Ganesh",
  "Gaurav Kavya Krishna Lakshmi Manoj Meera Neha Nikhil Pooja Priya Rahul",
  "Raj Rajesh Ram Ravi Rohit Sanjay Sita Sunil Sunita Suresh Vijay Vikram",
  // East and Southeast Asian.
  "Hiroshi Kenji Haruto Yuki Sakura Takeshi Yuto Akira Aiko Hana Minato",
  "Ren Sora Wei Fang Jing Lei Li Ling Min Ming Na Ping Qiang Xiu Yan Yi",
  "Yong Hao Jun Mei Xin Ying Ji Hoon Jisoo Minjun Seojun Sung Hyun Jin",
  "Anh Binh Duc Hung Lan Linh Long Mai Minh Nam Phuong Thanh Trang Tuan",
  "Siti Budi Putri Agus Dewi Rizal Ayu Juan Jose Mark Joy",
  // African.
  "Abebe Adaeze Amara Ayodele Chinedu Chioma Kwame Kofi Ama Thabo Sipho",
  "Zanele Nomvula Tendai Wanjiru Kamau Amani Baraka",
].flatMap((line: string): Array<string> => {
  return line.split(" ");
});

export const FAMILY_NAMES: ReadonlyArray<string> = [
  // English.
  "Adams Allen Anderson Armstrong Bailey Baker Banks Barnes Bell Bennett",
  "Black Bond Brooks Brown Bryant Burke Bush Butler Campbell Carter",
  "Chambers Clark Cole Coleman Collins Cook Cooper Cox Crawford Cunningham",
  "Davies Davis Dixon Edwards Ellis Evans Fields Fisher Fleming Ford Foster",
  "Fowler Fox Fuller Gardner Gates Gibson Gordon Graham Grant Gray Green",
  "Griffin Hall Hamilton Harding Harris Harrison Hart Hayes Henderson",
  "Hill Holder Holmes Hooker Howard Hughes Hunt Hunter Jackson James",
  "Jenkins Johnson Jones Jordan Kelly Kennedy King Knight Lander Lane",
  "Lawrence Lee Lewis Lister Long Lovelace Marshall Martin Mason Masters",
  "Matthews Miller Mills Mitchell Moore Morgan Morris Murphy Murray Myers",
  "Nash Nelson Newman Owens Packer Page Palmer Parker Parks Patterson",
  "Payne Perry Peters Phillips Porter Powell Price Reed Reynolds Richards",
  "Richardson Rivers Roberts Robinson Rogers Ross Russell Sanders Scott",
  "Sellers Shaw Short Simmons Simpson Smith Spencer Stevens Stewart Stone",
  "Sullivan Taylor Thomas Thompson Tucker Turner Walker Wallace Ward",
  "Warren Washington Waters Watson Watts Webb Webber Wells West White",
  "Williams Wilson Wood Woods Wright Young Hopper Doe",
  // Spanish and Portuguese.
  "Alvarez Castillo Castro Cruz Diaz Fernandez Flores Garcia Gomez",
  "Gonzalez Gutierrez Hernandez Jimenez Lopez Martinez Mendoza Morales",
  "Moreno Munoz Navarro Ortiz Perez Ramirez Ramos Reyes Rodriguez Romero",
  "Ruiz Sanchez Torres Vargas Vasquez Almeida Alves Barbosa Carvalho",
  "Costa Ferreira Gomes Lima Martins Oliveira Pereira Ribeiro Rocha",
  "Santos Silva Sousa",
  // French, Italian, German, Dutch, Nordic.
  "Bernard Bertrand Bonnet Dubois Dupont Durand Fontaine Fournier Garnier",
  "Girard Lambert Laurent Lefebvre Leroy Martin Mercier Michel Moreau",
  "Petit Richard Robert Rousseau Roux Simon Thomas Vincent Bianchi Bruno",
  "Colombo Conti Costa Esposito Ferrari Galli Greco Lombardi Marino",
  "Ricci Romano Rossi Russo Bauer Becker Braun Fischer Hartmann Hoffmann",
  "Klein Koch Krause Lange Mayer Meier Meyer Muller Neumann Richter",
  "Schmidt Schmitt Schneider Schulz Schwarz Wagner Walter Weber Werner",
  "Wolf Zimmermann Bakker Bos Dekker Jansen Janssen Mulder Peeters",
  "Smit Visser Vos Andersen Andersson Berg Eriksson Hansen Johansson",
  "Karlsson Larsen Lindberg Nielsen Nilsson Olsen Pedersen Persson",
  "Svensson",
  // Slavic, Greek, Turkish.
  "Ivanov Kowalski Kozlov Kuznetsov Lewandowski Morozov Novak Novikov",
  "Nowak Petrov Popov Smirnov Sokolov Volkov Wisniewski Wojcik Horvat",
  "Kovacs Nagy Papadopoulos Georgiou Demir Kaya Ozturk Sahin Yilmaz Celik",
  // Arabic, Persian, Hebrew.
  "Abdullah Ahmadi Al Hassan Hussein Ibrahim Karimi Khalil Khan Mansour",
  "Mohammadi Nasser Rahman Saleh Hosseini Rezaei Cohen Levi Mizrahi",
  "Friedman Katz Goldberg",
  // South Asian.
  "Agarwal Banerjee Bhat Chopra Das Desai Gupta Iyer Joshi Kapoor Kumar",
  "Malhotra Mehta Menon Mishra Nair Patel Rao Reddy Shah Sharma Singh",
  "Verma",
  // East and Southeast Asian.
  "Chen Gao Guo He Hu Huang Li Lin Liu Luo Ma Sun Wang Wu Xu Yang Zhang",
  "Zhao Zhou Zhu Chan Wong Cheung Lau Leung Ng Abe Hayashi Inoue Ito",
  "Kato Kobayashi Matsumoto Nakamura Saito Sasaki Sato Suzuki Takahashi",
  "Tanaka Watanabe Yamada Yamaguchi Yamamoto Yoshida Choi Jung Kang Kim",
  "Lee Park Yoon Lim Han Shin Nguyen Tran Le Pham Hoang Huynh Phan Vu Vo",
  "Dang Bui Do Ho Ngo Duong Ly Santoso Wijaya Tan Lim Ong Cruz Reyes",
  "Bautista Garcia Mendoza",
  // African.
  "Adeyemi Okafor Okonkwo Mensah Boateng Dlamini Nkosi Ndlovu Mwangi",
  "Otieno Kamau Abebe Tesfaye Mohamud",
].flatMap((line: string): Array<string> => {
  return line.split(" ");
});

/*
 * PEOPLE'S NAMES AS THEIR PEOPLE WRITE THEM (#11339).
 *
 * What CodeWordsOfOtherLanguages.test.ts holds the vocabularies of the
 * languages after English to: the commonest given and family names of the
 * countries that write German, French, Spanish, Portuguese, Italian and
 * Dutch, in their own letters ("Müller", "François", "Gonçalves"), with the
 * names a word of those languages also is ("Das", "Vos", "Neuer",
 * "Campos", "Conti") or English's ("Post", "Constant").
 */
export const NAMES_IN_THEIR_OWN_LETTERS: ReadonlyArray<string> = [
  // German.
  "Müller Schmidt Schneider Fischer Weber Meyer Wagner Becker Schulz",
  "Hoffmann Schäfer Koch Bauer Richter Klein Wolf Schröder Neumann Schwarz",
  "Zimmermann Braun Krüger Hofmann Hartmann Lange Schmitt Werner Schmitz",
  "Krause Meier Lehmann Schmid Schulze Maier Köhler Herrmann König Walter",
  "Mayer Huber Kaiser Fuchs Peters Lang Scholz Möller Weiß Jung Hahn",
  "Schubert Vogel Friedrich Keller Günther Frank Berger Winkler Roth Beck",
  "Lorenz Baumann Franke Albrecht Schuster Simon Ludwig Böhm Winter Kraus",
  "Schumacher Krämer Vogt Stein Jäger Otto Sommer Groß Seidel Heinrich",
  "Brandt Haas Schreiber Graf Schulte Dietrich Ziegler Kuhn Kühn Pohl Engel",
  "Horn Busch Bergmann Voigt Sauer Arnold Wolff Pfeiffer Lagerfeld Neuer",
  "Gottschalk Strauß Oßwald Grundmann Kaufmann Jürgen Jörg Björn Sören",
  "Günter Uwe Dieter Klaus Wolfgang Helmut Manfred Rüdiger Hans Heinz",
  "Horst Gerhard Karl-Heinz Hans-Peter Ursula Renate Monika Brigitte Gisela",
  "Jutta Bärbel Käthe Grete Lieselotte Hannelore Waltraud Gudrun Sigrid",
  "Ingeborg Hildegard Ernst Fritz Kurt Emil Anton Konrad Lothar Volker",
  "Ralf Torsten Sven Kai Lars Jens Nils Timo Tobias Lukas Leon Finn Jonas",
  "Elias Felix Maximilian Ben Noah Emma Mia Hannah Lina Lea Ella Clara",
  "Leonie Johanna Frieda Greta Mathilda Ida",
  // French.
  "Martin Bernard Dubois Thomas Robert Richard Petit Durand Leroy Moreau",
  "Laurent Lefebvre Michel David Bertrand Roux Vincent Fournier Morel",
  "Girard André Lefèvre Mercier Dupont Lambert Bonnet François Legrand",
  "Garnier Faure Rousseau Blanc Guérin Henry Roussel Nicolas Perrin Morin",
  "Mathieu Clément Gauthier Dumont Fontaine Chevalier Robin Masson Gérard",
  "Boyer Denis Lemaire Duval Joly Gautier Roger Roche Roy Noël Lucas",
  "Meunier Jean Marchand Dufour Blanchard Marie Barbier Brun Dumas Brunet",
  "Leroux Colin Pierre Renard Arnaud Rolland Caron Aubert Giraud Leclerc",
  "Vidal Bourgeois Renaud Lemoine Picard Gaillard Philippe Lacroix Fabre",
  "Dupuis Olivier Hubert Louis Charles Guillot Rivière Guillaume Adam Rey",
  "Moulin Lecomte Ménard Fleury Deschamps Carpentier Julien Benoît Paris",
  "Maillard Aubry Vasseur Renault Jacquet Collet Prévost Poirier Royer",
  "Huet Baron Dupuy Pons Paul Carré Breton Rémy Perrot Guyot Barré Marty",
  "Cousin Page Lien René Alain Jacques Marcel Daniel Claude Christian",
  "Henri Georges Patrick Christophe Joseph Éric Frédéric Stéphane Pascal",
  "Thierry Sébastien Jeanne Françoise Monique Catherine Nathalie Isabelle",
  "Jacqueline Anne Sylvie Martine Madeleine Nicole Suzanne Hélène",
  "Christine Marguerite Denise Louise Christiane Valérie Sophie Chantal",
  "Céline Émilie Élodie Aurélie Camille Léa Chloé Manon Inès Zoé Clémence",
  "Margaux Mathilde Agnès Noémie Gaëlle Maëlle Loïc Gaël Hervé Raphaël",
  "Joël Mickaël Aimé Désiré Constant Modeste",
  // Spanish.
  "García Rodríguez González Fernández López Martínez Sánchez Pérez Gómez",
  "Martín Jiménez Ruiz Hernández Díaz Moreno Muñoz Álvarez Romero Alonso",
  "Gutiérrez Navarro Torres Domínguez Vázquez Ramos Gil Ramírez Serrano",
  "Blanco Molina Morales Suárez Ortega Delgado Castro Ortiz Rubio Marín",
  "Sanz Núñez Iglesias Medina Garrido Cortés Castillo Santos Lozano",
  "Guerrero Cano Prieto Méndez Cruz Calvo Gallego León Márquez Herrera",
  "Peña Flores Cabrera Campos Vega Fuentes Carrasco Diez Caballero Reyes",
  "Nieto Aguilar Pascual Santana Herrero Lorenzo Montero Hidalgo Giménez",
  "Ibáñez Ferrer Durán Santiago Benítez Mora Vicente Vargas Arias Carmona",
  "Crespo Román Pastor Soto Sáez Velasco Moya Soler Parra Esteban Bravo",
  "Gallardo Rojas José Manuel Francisco Juan Javier Carlos Jesús",
  "Alejandro Miguel Rafael Pedro Pablo Ángel Sergio Fernando Jorge Luis",
  "Alberto Álvaro Adrián Diego Raúl Enrique Ramón Iván Rubén Óscar Andrés",
  "Joaquín Eduardo Víctor Roberto Jaime Mario Ignacio Alfonso Salvador",
  "Ricardo Marcos Jordi Emilio Julián Julio Guillermo Gabriel Tomás",
  "Agustín Marc Gonzalo Félix Hugo Mateo Leo Nicolás María Carmen Ana",
  "Isabel Laura Cristina Marta Lucía Pilar Elena Sara Paula Raquel Rosa",
  "Manuela Mercedes Rocío Beatriz Silvia Patricia Alba Andrea Irene Julia",
  "Montserrat Nuria Rosario Teresa Claudia Inmaculada Sofía Martina",
  "Valeria Daniela Carla Noa Olivia Lola Alma Paz Luz Dolores Consuelo",
  "Soledad Esperanza Amparo Remedios Asunción Concepción Victoria Gloria",
  // Portuguese.
  "Silva Ferreira Pereira Oliveira Costa Rodrigues Martins Sousa",
  "Fernandes Gonçalves Gomes Lopes Marques Alves Almeida Ribeiro Pinto",
  "Carvalho Teixeira Moreira Correia Mendes Nunes Soares Vieira Monteiro",
  "Cardoso Rocha Raposo Neves Coelho Cunha Pires Reis Simões Antunes Matos",
  "Fonseca Machado Araújo Barbosa Tavares Lourenço Figueiredo Azevedo",
  "Freitas Henriques Lima Batista Dias Mota Leite Guerra Nogueira Andrade",
  "Magalhães Brito Vaz Sá Melo Morais Faria João António Luís Paulo Rui",
  "Tiago Nuno André Bruno Diogo Gonçalo Duarte Martim Rodrigo Afonso",
  "Joana Mariana Carolina Leonor Matilde Margarida Francisca Luísa Rita",
  "Catarina Graça Conceição Fátima Glória Lurdes Céu",
  // Italian.
  "Rossi Russo Ferrari Esposito Bianchi Romano Colombo Ricci Marino Greco",
  "Gallo Conti De Luca Mancini Giordano Rizzo Lombardi Moretti Barbieri",
  "Santoro Mariani Rinaldi Caruso Ferrara Galli Martini Leone Longo",
  "Gentile Martinelli Vitale Lombardo Serra Coppola Santis D'Angelo",
  "Marchetti Parisi Villa Conte Ferraro Ferri Fabbri Bianco Marini Grasso",
  "Valentini Messina Sala Angelis Gatti Pellegrini Palumbo Sanna Farina",
  "Rizzi Monti Cattaneo Morelli Amato Silvestri Mazza Testa Grassi",
  "Pellegrino Carbone Giuliani Benedetti Barone Rossetti Caputo Montanari",
  "Palmieri Bernardi Martino Fiore Ferretti Bellini Basile Riva Donati",
  "Piras Vitali Battaglia Sartori Neri Costantini Milani Pagano Pagani",
  "Ruggiero Sorrentino D'Amico Orlando Negri Carta Porta Piano Pace",
  "Giuseppe Giovanni Luigi Angelo Vincenzo Pietro Salvatore Carlo Franco",
  "Domenico Michele Giorgio Aldo Luciano Marco Alessandro Matteo Leonardo",
  "Gabriele Riccardo Tommaso Edoardo Federico Davide Simone Stefano Fabio",
  "Massimo Luca Giulia Giuseppina Angela Giovanna Lucia Carmela Caterina",
  "Francesca Antonietta Concetta Margherita Franca Paola Aurora Alice",
  "Ginevra Giorgia Beatrice Chiara Alessia Valentina Federica Elisa Serena",
  "Gioia Fortunato Felice Benvenuto Bianca Vittoria Speranza Nicolò",
  "Secondo Ora",
  // Dutch.
  "Jong Jansen Vries Berg Dijk Bakker Janssen Visser Smit Meijer Boer",
  "Mulder Groot Bos Vos Hendriks Leeuwen Dekker Brouwer Wit Dijkstra",
  "Smits Graaf Meer Linden Kok Jacobs Haan Vermeulen Heuvel Veen Broek",
  "Bruijn Bruin Heijden Schouten Beek Willems Vliet Ven Hoekstra Maas",
  "Verhoeven Koster Dam Wal Prins Blom Huisman Peeters Jonge Kuipers Wijk",
  "Post Kuiper Veenstra Kramer Brink Scholten Van Johannes",
  "Cornelis Hendrik Willem Pieter Gerrit Jacobus Adrianus Petrus Dirk",
  "Daan Sem Levi Milan Bram Luuk Thijs Jesse Ruben Sanne Lotte Anouk",
  "Fleur Lieke Femke Roos Tess Noor Mila Lisa Cornelia Hendrika",
  "Wilhelmina Geertruida Grietje Aaltje Neeltje Antje Trijntje Joost",
  "Maarten Stijn Wouter Jeroen Bas Koen Niels Tim Rik Sjoerd Floris Tijn",
  "Teun Gijs",
].flatMap((line: string): Array<string> => {
  return line.split(" ");
});

/*
 * Japanese names as they are written: the commonest family and given
 * names in kanji, given names in hiragana - of one kana a particle is too
 * ("もも", "はな", "とも") - and names written in katakana.
 */
export const JAPANESE_NAMES: ReadonlyArray<string> = [
  "佐藤 鈴木 高橋 田中 伊藤 渡辺 山本 中村 小林 加藤 吉田 山田 佐々木",
  "山口 松本 井上 木村 林 斎藤 清水 山崎 森 池田 橋本 阿部 石川 山下",
  "中島 石井 小川 前田 岡田 長谷川 藤田 後藤 近藤 村上 遠藤 青木 坂本",
  "斉藤 福田 太田 西村 藤井 金子 岡本 藤原 中野 三浦 原田 中川 松田",
  "竹内 小野 田村 中山 和田 石田 森田 上田 原 内田 柴田 酒井 宮崎 横山",
  "高木 安藤 宮本 大野 小島 谷口 工藤 高田 丸山 今井 河野 藤本 村田",
  "武田 上野 杉山 増田 小山 大塚 平野 菅原 久保 松井 千葉 岩崎 桜井",
  "木下 野口 松尾 菊地 野村 新井 出口 成田 有田 金田 番場 入江 結城",
  "翔太 蓮 大翔 陽翔 湊 樹 悠真 陽菜 結衣 葵 美咲 凛 結菜 芽依 莉子 花",
  "愛 優 誠 健太 大輔 拓也 直樹 和也 達也 翔 健 浩 隆 博 明 修 学 進 勇",
  "豊 茂 実 清 弘 正 勝 一郎 太郎 花子 恵子 洋子 幸子 和子 久美子 由美子",
  "真由美 智子 裕子 美穂 勇気 希望 光 翼",
  "さくら ひなた あゆみ めぐみ ゆかり みゆき さゆり ひろみ はな もも ゆい",
  "あい まい えみ ゆき かな とも のぞみ かおり はると あかね ひかり こと",
  "マイケル ジョン メアリー マリア アンナ ポール デイビッド サラ マーク",
  "グレース ケン ジョー エミリー",
].flatMap((line: string): Array<string> => {
  return line.split(" ");
});
